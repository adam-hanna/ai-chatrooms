//! The link of the phone to a computer, with a stand-in computer and a clock
//! that the test moves (issue 1.2; `docs/design-phone.md`, sections 6.4, 7.3
//! and 7.4). No socket, no relay, no lookup and no real seconds.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic; the lints of the crate are for its code."
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use aichatrooms_remote::client::testing::ManualClock;
use aichatrooms_remote::client::{
    CLOSE_CODE_WAIT, CallError, CallRequest, Clock, Ending, Link, LinkConfig, LinkEvent,
    OUTCOME_UNKNOWN, Route,
};
use aichatrooms_remote::surface::{self, Effect};
use aichatrooms_remote::view::{LinkState, Reason, UpdateSide};
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, Call, CloseCode, ComputerVersion, Confirmation, PUSH_FRAME_MAX, Push,
    REPLY_FRAME_MAX, Reply,
};
use common::{
    Accepted, COMPUTER, ComputerConn, PHONE_APP, Plan, RELAY, StandIn, guard, read, turns, write,
};
use serde_json::{Value, json};
use tokio::io::DuplexStream;
use tokio::sync::mpsc;

const START: i64 = 1_800_000_000_000;

/// A close code and its reason, or `None` for a connection that breaks.
type Close = Option<(u64, Vec<u8>)>;

struct Rig {
    net: StandIn,
    accepted: Accepted,
    clock: Arc<ManualClock>,
    link: Arc<Link>,
    events: mpsc::Receiver<LinkEvent>,
}

fn rig(relay: Option<&str>, plans: Vec<Plan>) -> Rig {
    let (net, accepted) = StandIn::new([1; 32]);
    net.plan(plans);
    let clock = ManualClock::new(START);
    let (link, events) = Link::start(
        LinkConfig {
            computer: COMPUTER,
            relay: relay.map(str::to_owned),
            app_version: PHONE_APP.to_owned(),
        },
        Arc::new(net.clone()),
        clock.clone(),
    );
    Rig {
        net,
        accepted,
        clock,
        link: Arc::new(link),
        events,
    }
}

impl Rig {
    async fn state(&self, what: &str, test: impl Fn(&LinkState) -> bool) -> LinkState {
        let mut state = self.link.state();
        guard(what, state.wait_for(|state| test(state)))
            .await
            .expect("the link runs")
            .clone()
    }

    async fn welcome_event(&mut self) -> LinkEvent {
        let event = guard("the Welcome event", self.events.recv())
            .await
            .expect("an event");
        assert!(matches!(event, LinkEvent::Welcome { .. }), "{event:?}");
        event
    }

    /// Accepts the next connection and says `Welcome`.
    async fn connect(&mut self, boot_id: &str) -> Session {
        let mut computer = self.accepted.next().await;
        let (control, events) = computer.welcome(boot_id).await;
        self.welcome_event().await;
        self.state("connected", |state| {
            matches!(state, LinkState::Connected { .. })
        })
        .await;
        Session {
            computer,
            _control: control,
            events,
        }
    }

    /// Lets the link run until `count` sleeps of the clock wait.
    async fn sleepers(&self, count: usize) {
        assert!(
            self.clock.until_sleepers(count).await,
            "the link did not reach {count} waits: {:?}",
            self.clock.waits()
        );
    }

    fn spawn_call(
        &self,
        request: CallRequest,
    ) -> tokio::task::JoinHandle<Result<Value, CallError>> {
        let link = self.link.clone();
        tokio::spawn(async move { link.call(request).await })
    }
}

struct Session {
    computer: ComputerConn,
    _control: DuplexStream,
    events: DuplexStream,
}

impl Session {
    async fn next_call(&mut self) -> (Call, DuplexStream) {
        let mut stream = self.computer.accept_bi().await;
        let call: Call = read(&mut stream, CALL_FRAME_MAX).await;
        (call, stream)
    }
}

/// A phone command of this effect, from the surface itself.
fn phone_command(effect: Effect, skip: &[&str], args: &Value) -> &'static str {
    surface::COMMANDS
        .iter()
        .find(|rule| {
            rule.phone()
                && rule.effect == effect
                && !skip.contains(&rule.name)
                && !surface::needs_proof(rule.name, args)
        })
        .map(|rule| rule.name)
        .expect("such a command")
}

fn read_request() -> CallRequest {
    let args = json!({});
    CallRequest::new(
        phone_command(
            Effect::Read,
            aichatrooms_remote::client::OWN_LIMIT_READS,
            &args,
        ),
        args,
    )
    .unwrap()
}

fn change_request() -> CallRequest {
    let args = json!({ "text": "hello" });
    CallRequest::new(phone_command(Effect::Change, &[], &args), args).unwrap()
}

fn version_reason(oldest: u32, protocol: u32) -> Vec<u8> {
    serde_json::to_vec(&ComputerVersion {
        oldest_protocol: oldest,
        protocol,
        app_version: "0.9.0".to_owned(),
    })
    .unwrap()
}

#[tokio::test]
async fn each_close_code_gives_its_reason_and_its_next_step() {
    // (what the computer does, online, the reason, the phone tries again).
    let cases: Vec<(Close, bool, Reason, bool)> = vec![
        (Some((1, vec![])), true, Reason::NotPaired, false),
        (
            Some((2, version_reason(2, 3))),
            true,
            Reason::Version {
                side: UpdateSide::Phone,
            },
            false,
        ),
        (
            Some((2, version_reason(0, 0))),
            true,
            Reason::Version {
                side: UpdateSide::Computer,
            },
            false,
        ),
        (
            Some((2, b"not json".to_vec())),
            true,
            Reason::Version {
                side: UpdateSide::Phone,
            },
            false,
        ),
        (Some((3, vec![])), true, Reason::RemoteOff, false),
        (Some((4, vec![])), true, Reason::Replaced, false),
        (
            Some((5, vec![])),
            true,
            Reason::Stopping { update: false },
            true,
        ),
        (
            Some((5, wire::STOPPING_FOR_UPDATE.to_vec())),
            true,
            Reason::Stopping { update: true },
            true,
        ),
        (Some((6, vec![])), true, Reason::BadFrame, false),
        // A code that this build does not know, and code 0, is a normal
        // close: the general text of a closed connection (section 7.3).
        (
            Some((99, vec![])),
            true,
            Reason::Stopping { update: false },
            true,
        ),
        (
            Some((0, vec![])),
            true,
            Reason::Stopping { update: false },
            true,
        ),
        // No code: the connection broke.
        (None, true, Reason::Unreachable, true),
        (None, false, Reason::Offline, true),
    ];
    // Each close code of the wire has a case.
    for close in CloseCode::ALL {
        assert!(
            cases.iter().any(|(code, ..)| code
                .as_ref()
                .is_some_and(|(code, _)| *code == u64::from(close.code()))),
            "{close:?}"
        );
        assert_eq!(close.tries_again(), close == CloseCode::Stopping);
    }
    for (close, online, reason, tries_again) in cases {
        let mut rig = rig(None, vec![Plan::Accept]);
        let session = rig.connect("boot-1").await;
        rig.net.set_online(online);
        match &close {
            Some((code, bytes)) => session.computer.close(*code, bytes),
            None => session.computer.lose(),
        }
        let state = rig
            .state("the end of the connection", |state| {
                matches!(
                    state,
                    LinkState::Retrying { .. } | LinkState::Stopped { .. }
                )
            })
            .await;
        match state {
            LinkState::Retrying {
                reason: got,
                next_try_at,
            } => {
                assert!(tries_again, "{close:?}: the phone must stop");
                assert_eq!(got, reason, "{close:?}");
                assert_eq!(next_try_at, rig.clock.now_ms() + 1_000, "{close:?}");
            }
            LinkState::Stopped { reason: got } => {
                assert!(!tries_again, "{close:?}: the phone must try again");
                assert_eq!(got, reason, "{close:?}");
                // A stopped link waits for the user or the app in front: no
                // sleep, no dial.
                rig.sleepers(0).await;
                rig.clock.advance(Duration::from_secs(3600));
                turns(50).await;
                assert_eq!(rig.net.routes().len(), 1, "{close:?}: no dial by itself");
                // A poke tries again at once.
                rig.link.poke();
                rig.state("a new try", |state| matches!(state, LinkState::Connecting))
                    .await;
                guard("a second dial", async {
                    while rig.net.routes().len() < 2 {
                        turns(1).await;
                    }
                })
                .await;
            }
            other => panic!("{other:?}"),
        }
        rig.link.stop().await;
    }
}

#[tokio::test]
async fn the_phone_closes_with_bad_frame_and_stops_on_a_frame_of_another_protocol() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    // An event of a type that this build does not know.
    let mut bytes = br#"{"type":"surprise","seq":1}"#.to_vec();
    let mut frame = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
    frame.append(&mut bytes);
    tokio::io::AsyncWriteExt::write_all(&mut session.events, &frame)
        .await
        .unwrap();
    let state = rig
        .state("stopped", |state| {
            matches!(state, LinkState::Stopped { .. })
        })
        .await;
    assert_eq!(
        state,
        LinkState::Stopped {
            reason: Reason::BadFrame
        }
    );
    assert_eq!(
        session.computer.conn.phone_code(),
        Some(CloseCode::BadFrame.code())
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn the_waits_of_section_7_4() {
    // The relay that the phone knows gets 5 s, then the lookup 20 s.
    let rig = rig(Some(RELAY), vec![Plan::Hang, Plan::Hang]);
    rig.sleepers(1).await;
    assert_eq!(rig.net.routes(), [Route::Relay(RELAY.to_owned())]);
    assert_eq!(rig.clock.waits(), [wire::DIAL_WITH_RELAY]);
    rig.clock.advance(wire::DIAL_WITH_RELAY);
    rig.sleepers(1).await;
    assert_eq!(rig.net.routes().last(), Some(&Route::Lookup));
    assert_eq!(rig.clock.waits(), [wire::DIAL_WITH_LOOKUP]);
    rig.clock.advance(wire::DIAL_WITH_LOOKUP);
    // Then the time between two tries: 1 s, doubled up to 30 s.
    let mut waits = Vec::new();
    for _ in 0..7 {
        let state = rig
            .state("retrying", |state| {
                matches!(state, LinkState::Retrying { .. })
            })
            .await;
        let LinkState::Retrying {
            reason,
            next_try_at,
        } = state
        else {
            unreachable!()
        };
        assert_eq!(reason, Reason::Unreachable);
        let wait = next_try_at - rig.clock.now_ms();
        waits.push(wait / 1000);
        rig.sleepers(1).await;
        // The next try fails at once on both routes.
        rig.net
            .plan([Plan::Fail(Ending::Lost), Plan::Fail(Ending::Lost)]);
        rig.clock
            .advance(Duration::from_millis(u64::try_from(wait).unwrap()));
        rig.state("a new try", |state| !matches!(state, LinkState::Retrying { next_try_at: at, .. } if *at == next_try_at))
            .await;
    }
    assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
    // A change of the network tries at once.
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    let dials = rig.net.routes().len();
    rig.net.plan([Plan::Hang]);
    rig.link.network_changed().await;
    guard("a dial at once", async {
        while rig.net.routes().len() == dials {
            turns(1).await;
        }
    })
    .await;
    rig.link.stop().await;
    assert_eq!(rig.clock.sleepers(), 0);
}

#[tokio::test]
async fn hello_to_welcome_has_ten_seconds() {
    let rig = rig(None, vec![Plan::Accept]);
    let mut accepted = rig.accepted;
    let mut computer = accepted.next().await;
    let mut control = computer.accept_bi().await;
    let _hello: aichatrooms_remote::wire::FromPhone =
        read(&mut control, wire::CONTROL_FRAME_MAX).await;
    assert!(rig.clock.until_sleepers(1).await);
    assert_eq!(rig.clock.waits(), [wire::HELLO_TO_WELCOME]);
    rig.clock
        .advance(wire::HELLO_TO_WELCOME - Duration::from_millis(1));
    turns(50).await;
    assert!(matches!(*rig.link.state().borrow(), LinkState::Connecting));
    rig.clock.advance(Duration::from_millis(1));
    let mut state = rig.link.state();
    let state = guard(
        "retrying",
        state.wait_for(|state| matches!(state, LinkState::Retrying { .. })),
    )
    .await
    .unwrap()
    .clone();
    assert!(matches!(
        state,
        LinkState::Retrying {
            reason: Reason::Unreachable,
            ..
        }
    ));
    assert_eq!(computer.conn.ending(), Some(Ending::Local));
    rig.link.stop().await;
}

#[tokio::test]
async fn a_read_has_sixty_seconds_and_a_change_has_no_limit() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;

    // A read: "try again" after 60 s.
    let read_call = rig.spawn_call(read_request());
    let (call, _stream) = session.next_call().await;
    assert_eq!(call.request_id, None, "a read has no request ID");
    rig.sleepers(1).await;
    assert_eq!(rig.clock.waits(), [wire::READ_WITH_NO_ANSWER]);
    rig.clock
        .advance(wire::READ_WITH_NO_ANSWER - Duration::from_millis(1));
    turns(50).await;
    assert!(!read_call.is_finished());
    rig.clock.advance(Duration::from_millis(1));
    assert_eq!(
        guard("the read", read_call).await.unwrap(),
        Err(CallError::TimedOut)
    );

    // `list_models` keeps its own limit in the core.
    let models = rig.spawn_call(CallRequest::new("list_models", json!({})).unwrap());
    let (call, mut stream) = session.next_call().await;
    assert_eq!(call.command, "list_models");
    turns(50).await;
    assert_eq!(rig.clock.sleepers(), 0);
    rig.clock.advance(Duration::from_secs(600));
    turns(50).await;
    assert!(!models.is_finished());
    write(
        &mut stream,
        &Reply::Done { value: json!([]) },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(guard("list_models", models).await.unwrap(), Ok(json!([])));

    // A change: no limit while the connection is alive.
    let change = rig.spawn_call(change_request());
    let (call, mut stream) = session.next_call().await;
    assert!(wire::is_request_id(call.request_id.as_deref().unwrap()));
    turns(50).await;
    assert_eq!(rig.clock.sleepers(), 0);
    rig.clock.advance(Duration::from_secs(3600));
    turns(50).await;
    assert!(!change.is_finished());
    write(
        &mut stream,
        &Reply::Failed {
            kind: "invalid".into(),
            message: "no".into(),
        },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::Failed {
            kind: "invalid".into(),
            message: "no".into()
        })
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn with_no_connection_a_call_fails_at_once_and_a_read_ends_with_the_connection() {
    let rig = rig(None, vec![Plan::Hang]);
    assert_eq!(
        rig.link.call(change_request()).await,
        Err(CallError::NotConnected)
    );
    assert_eq!(
        rig.link.call(read_request()).await,
        Err(CallError::NotConnected)
    );
    assert_eq!(CallError::NotConnected.kind(), "unavailable");
    rig.link.stop().await;

    let mut rig = self::rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let read_call = rig.spawn_call(read_request());
    let _ = session.next_call().await;
    session.computer.lose();
    assert_eq!(
        guard("the read", read_call).await.unwrap(),
        Err(CallError::Lost)
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn a_change_that_was_open_at_a_break_goes_again_with_the_same_id() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let request = change_request();
    let id = request.request_id().unwrap().to_owned();
    let change = rig.spawn_call(request);
    let (first, _stream) = session.next_call().await;
    assert_eq!(first.request_id.as_deref(), Some(id.as_str()));
    // The connection breaks before the answer.
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    assert!(!change.is_finished());
    // The next connection has the same `bootId`: the phone sends the change
    // again with the same request ID and the same content.
    rig.net.plan([Plan::Accept]);
    rig.sleepers(2).await;
    rig.clock.advance(wire::RETRY_FIRST);
    let mut session = rig.connect("boot-1").await;
    let (again, mut stream) = session.next_call().await;
    assert_eq!(again, first);
    write(
        &mut stream,
        &Reply::Done {
            value: json!("done"),
        },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Ok(json!("done"))
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn a_new_boot_id_ends_each_open_change_with_no_known_outcome() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let _ = session.next_call().await;
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    rig.net.plan([Plan::Accept]);
    rig.sleepers(2).await;
    rig.clock.advance(wire::RETRY_FIRST);
    let mut computer = rig.accepted.next().await;
    let (_control, _events) = computer.welcome("boot-2").await;
    let event = guard("the Welcome event", rig.events.recv()).await.unwrap();
    assert!(matches!(
        event,
        LinkEvent::Welcome {
            restarted: true,
            ..
        }
    ));
    let result = guard("the change", change).await.unwrap();
    assert_eq!(result, Err(CallError::OutcomeUnknown));
    assert_eq!(result.unwrap_err().message(), OUTCOME_UNKNOWN);
    // The phone never sends it again.
    turns(100).await;
    assert!(computer.try_accept_bi().is_none());
    rig.link.stop().await;
}

#[tokio::test]
async fn after_five_minutes_with_no_connection_an_open_change_is_not_sent_again() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let _ = session.next_call().await;
    let lost_at = rig.clock.now_ms();
    session.computer.lose();
    // Each dial hangs until its time limit.
    guard("the end of the change", async {
        while !change.is_finished() {
            rig.sleepers(1).await;
            let next = rig.clock.waits()[0];
            rig.clock.advance(next);
            turns(20).await;
        }
    })
    .await;
    let ended_at = rig.clock.now_ms();
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    assert!(ended_at - lost_at >= 300_000, "{}", ended_at - lost_at);
    // A dial that ran at the end of the 5 minutes ends first: at most the
    // two dials and the Hello after it.
    assert!(
        ended_at - lost_at <= 300_000 + 35_000,
        "{}",
        ended_at - lost_at
    );
    // The computer comes back with the same `bootId`: the change does not go.
    rig.net.plan([Plan::Accept]);
    rig.link.poke();
    let mut computer = rig.accepted.next().await;
    let (_control, _events) = computer.welcome("boot-1").await;
    rig.welcome_event().await;
    turns(100).await;
    assert!(computer.try_accept_bi().is_none());
    rig.link.stop().await;
}

/// Lets the open change of `change` run out with each dial hanging until
/// its time limit, and gives the monotonic time from `lost_at` to its end.
async fn mono_until_the_end(
    rig: &mut Rig,
    change: &tokio::task::JoinHandle<Result<Value, CallError>>,
    lost_at: i64,
) -> i64 {
    guard("the end of the change", async {
        while !change.is_finished() {
            rig.sleepers(1).await;
            let next = rig.clock.waits()[0];
            rig.clock.advance(next);
            turns(20).await;
        }
    })
    .await;
    rig.clock.mono_ms() - lost_at
}

/// Issue #599 (review of PR #600, P3 1): the wall clock of the phone goes
/// back 10 minutes while a change is open and the link is down. The life
/// of the change still ends 5 minutes after its first send, by the
/// monotonic clock: the phone never sends it after the computer forgot it.
#[tokio::test]
async fn a_wall_clock_that_goes_back_does_not_make_the_life_of_a_change_longer() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let _ = session.next_call().await;
    let lost_at = rig.clock.mono_ms();
    session.computer.lose();
    rig.clock.shift_wall(-600_000);
    let lived = mono_until_the_end(&mut rig, &change, lost_at).await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    assert!(lived >= 300_000, "{lived}");
    // At most the two dials and the Hello after the end of the life.
    assert!(lived <= 300_000 + 35_000, "{lived}");
    rig.link.stop().await;
}

/// Issue #599: the earlier of the two clocks ends the life. A wall clock
/// that jumps 10 minutes forward ends the open change at the next look,
/// long before 5 minutes of the monotonic clock.
#[tokio::test]
async fn a_wall_clock_that_jumps_forward_ends_the_life_of_a_change_early() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let _ = session.next_call().await;
    let lost_at = rig.clock.mono_ms();
    session.computer.lose();
    rig.clock.shift_wall(600_000);
    let lived = mono_until_the_end(&mut rig, &change, lost_at).await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    assert!(lived < 300_000, "{lived}");
    rig.link.stop().await;
}

#[tokio::test]
async fn events_come_in_order_and_the_interest_goes_again_after_each_welcome() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    rig.link.interest(Some("room-1".into()), true).await;
    let interest: aichatrooms_remote::wire::FromPhone =
        read(&mut session._control, wire::CONTROL_FRAME_MAX).await;
    assert_eq!(
        interest,
        aichatrooms_remote::wire::FromPhone::Interest {
            room: Some("room-1".into()),
            front: true
        }
    );
    for seq in 1..=3 {
        write(
            &mut session.events,
            &Push::Event {
                seq,
                name: "room://changed".into(),
                payload: json!({ "n": seq }),
            },
            PUSH_FRAME_MAX,
        )
        .await;
    }
    for seq in 1..=3 {
        let event = guard("an event", rig.events.recv()).await.unwrap();
        assert!(matches!(event, LinkEvent::Push(Push::Event { seq: got, .. }) if got == seq));
        rig.link.ack(seq).await;
        let ack: aichatrooms_remote::wire::FromPhone =
            read(&mut session._control, wire::CONTROL_FRAME_MAX).await;
        assert_eq!(ack, aichatrooms_remote::wire::FromPhone::Ack { seq });
    }
    // A new connection: the phone says its interest again.
    session
        .computer
        .close(u64::from(CloseCode::Stopping.code()), b"");
    rig.net.plan([Plan::Accept]);
    rig.sleepers(1).await;
    rig.clock.advance(wire::RETRY_FIRST);
    let mut session = rig.connect("boot-2").await;
    let interest: aichatrooms_remote::wire::FromPhone =
        read(&mut session._control, wire::CONTROL_FRAME_MAX).await;
    assert!(matches!(
        interest,
        aichatrooms_remote::wire::FromPhone::Interest { .. }
    ));
    rig.link.stop().await;
}

#[tokio::test]
async fn no_task_and_no_connection_is_left_after_a_stop() {
    // A link with a session, a read and a change that wait, and both
    // readers.
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let read_call = rig.spawn_call(read_request());
    let change = rig.spawn_call(change_request());
    let _a = session.next_call().await;
    let _b = session.next_call().await;
    assert!(rig.link.live_tasks() >= 5, "{}", rig.link.live_tasks());
    rig.link.stop().await;
    assert_eq!(rig.link.live_tasks(), 0);
    assert_eq!(rig.clock.sleepers(), 0);
    // Only the test holds the connection, and the phone closed it.
    assert_eq!(Arc::strong_count(&session.computer.conn), 1);
    assert_eq!(session.computer.conn.ending(), Some(Ending::Local));
    assert_eq!(
        guard("the read", read_call).await.unwrap(),
        Err(CallError::Lost)
    );
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    // After the stop, a call fails at once and nothing starts.
    assert_eq!(
        rig.link.call(read_request()).await,
        Err(CallError::NotConnected)
    );
    assert_eq!(rig.link.live_tasks(), 0);
    drop(session);
    assert_eq!(rig.net.live_connections(), 0);

    // A stop in a dial that hangs, and in the wait between two tries.
    for plans in [vec![Plan::Hang], vec![Plan::Fail(Ending::Lost)]] {
        let rig = self::rig(None, plans);
        assert!(rig.clock.until_sleepers(1).await);
        rig.link.stop().await;
        assert_eq!(rig.link.live_tasks(), 0);
        assert_eq!(rig.clock.sleepers(), 0);
        assert_eq!(rig.net.live_connections(), 0);
    }
}

/// The stopping close codes of section 7.3.
const STOPPING: [CloseCode; 5] = [
    CloseCode::NotPaired,
    CloseCode::Version,
    CloseCode::RemoteOff,
    CloseCode::Replaced,
    CloseCode::BadFrame,
];

#[tokio::test]
async fn a_poke_while_connected_does_not_undo_a_stop_or_the_first_wait() {
    // The app came to the front, or the network changed, while the link was
    // connected. Then the computer closes with a code that stops.
    for close in STOPPING {
        for network in [false, true] {
            let mut rig = rig(None, vec![Plan::Accept]);
            let session = rig.connect("boot-1").await;
            if network {
                rig.link.network_changed().await;
            } else {
                rig.link.poke();
            }
            turns(20).await;
            session.computer.close(u64::from(close.code()), b"");
            rig.state("stopped", |state| {
                matches!(state, LinkState::Stopped { .. })
            })
            .await;
            turns(200).await;
            rig.clock.advance(Duration::from_secs(3600));
            turns(200).await;
            assert_eq!(rig.net.routes().len(), 1, "{close:?}: a dial by itself");
            assert!(
                matches!(*rig.link.state().borrow(), LinkState::Stopped { .. }),
                "{close:?}"
            );
            // A poke after the stop still tries at once.
            rig.link.poke();
            guard("a dial after a poke", async {
                while rig.net.routes().len() < 2 {
                    turns(1).await;
                }
            })
            .await;
            rig.link.stop().await;
        }
    }

    // A break after a poke while connected: the first wait is 1 s.
    let mut rig = rig(None, vec![Plan::Accept]);
    let session = rig.connect("boot-1").await;
    rig.link.poke();
    rig.link.network_changed().await;
    turns(20).await;
    session.computer.lose();
    let state = rig
        .state("retrying", |state| {
            matches!(state, LinkState::Retrying { .. })
        })
        .await;
    let LinkState::Retrying { next_try_at, .. } = state else {
        unreachable!()
    };
    assert_eq!(next_try_at, rig.clock.now_ms() + 1_000);
    turns(200).await;
    assert_eq!(rig.net.routes().len(), 1, "a dial with no wait");
    rig.clock
        .advance(wire::RETRY_FIRST - Duration::from_millis(1));
    turns(200).await;
    assert_eq!(rig.net.routes().len(), 1, "a dial before the first wait");
    rig.clock.advance(Duration::from_millis(1));
    guard("the dial after the first wait", async {
        while rig.net.routes().len() < 2 {
            turns(1).await;
        }
    })
    .await;
    rig.link.stop().await;
}

#[tokio::test]
async fn a_dial_before_the_five_minutes_and_a_welcome_after_them_end_the_change() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let _ = session.next_call().await;
    let lost_at = rig.clock.now_ms();
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    // The wait of 1 s and the end of the 5 minutes.
    rig.sleepers(2).await;
    let go = Arc::new(tokio::sync::Notify::new());
    // The relay that the phone learned fails at once, and the lookup holds.
    rig.net
        .plan([Plan::Fail(Ending::Lost), Plan::Held(go.clone())]);
    // The next try starts at 4 min 50 s.
    rig.clock.advance(Duration::from_secs(290));
    guard("the dial at 4 min 50 s", async {
        while rig.net.routes().len() < 3 {
            turns(1).await;
        }
    })
    .await;
    assert_eq!(rig.clock.now_ms() - lost_at, 290_000);
    rig.sleepers(1).await;
    assert_eq!(rig.clock.waits(), [wire::DIAL_WITH_LOOKUP]);
    // The dial ends at 5 min 5 s, and the Welcome with the same `bootId`
    // comes at 5 min 10 s.
    rig.clock.advance(Duration::from_secs(15));
    turns(50).await;
    assert!(!change.is_finished());
    go.notify_one();
    let mut computer = rig.accepted.next().await;
    rig.clock.advance(Duration::from_secs(5));
    assert_eq!(rig.clock.now_ms() - lost_at, 310_000);
    let (_control, _events) = computer.welcome("boot-1").await;
    rig.welcome_event().await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    // No call on the new connection.
    turns(100).await;
    assert!(computer.try_accept_bi().is_none());
    rig.link.stop().await;
}

#[tokio::test]
async fn a_connection_that_proves_another_key_is_closed_with_bad_frame() {
    let mut rig = rig(None, vec![Plan::AcceptAs([9; 32])]);
    let mut computer = rig.accepted.next().await;
    let state = rig
        .state("stopped", |state| {
            matches!(state, LinkState::Stopped { .. })
        })
        .await;
    assert_eq!(
        state,
        LinkState::Stopped {
            reason: Reason::BadFrame
        }
    );
    assert_eq!(computer.conn.phone_code(), Some(CloseCode::BadFrame.code()));
    // The phone sent nothing to it, not even the `Hello`.
    assert!(computer.try_accept_bi().is_none());
    rig.link.stop().await;
}

#[tokio::test]
async fn a_change_that_starts_while_a_session_begins_goes_one_time() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    // The app does not take its events: the queue of 64 fills.
    for seq in 1..=64 {
        write(
            &mut session.events,
            &Push::Event {
                seq,
                name: "room://changed".into(),
                payload: json!({}),
            },
            PUSH_FRAME_MAX,
        )
        .await;
    }
    guard("a full queue", async {
        while rig.events.len() < 64 {
            turns(1).await;
        }
    })
    .await;
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    rig.net.plan([Plan::Accept]);
    rig.sleepers(1).await;
    rig.clock.advance(wire::RETRY_FIRST);
    // The new session is set, and its start waits to give the `Welcome`
    // event to the full queue.
    let mut computer = rig.accepted.next().await;
    let (_control, _events) = computer.welcome("boot-1").await;
    rig.state("connected", |state| {
        matches!(state, LinkState::Connected { .. })
    })
    .await;
    // A change starts in this time: it goes on the new session.
    let change = rig.spawn_call(change_request());
    let mut stream = computer.accept_bi().await;
    let call: Call = read(&mut stream, CALL_FRAME_MAX).await;
    // The app takes its events: the start goes on.
    for _ in 0..65 {
        guard("an event", rig.events.recv()).await.unwrap();
    }
    turns(200).await;
    assert!(
        computer.try_accept_bi().is_none(),
        "the change went a second time"
    );
    write(
        &mut stream,
        &Reply::Done { value: json!(1) },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(guard("the change", change).await.unwrap(), Ok(json!(1)));
    assert!(call.request_id.is_some());
    rig.link.stop().await;
}

#[tokio::test]
async fn a_call_that_needs_the_proof_leaves_the_phone_only_with_its_confirmation() {
    let args = json!({});
    let name = surface::COMMANDS
        .iter()
        .find(|rule| rule.phone() && surface::needs_proof(rule.name, &args))
        .map(|rule| rule.name)
        .expect("a phone command that needs the proof");
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let request = CallRequest::new(name, args.clone()).unwrap();
    assert!(request.needs_proof());
    assert_eq!(
        guard("the refusal", rig.link.call(request)).await,
        Err(CallError::NeedsProof)
    );
    turns(50).await;
    assert!(session.computer.try_accept_bi().is_none());

    let request = CallRequest::new(name, args.clone())
        .unwrap()
        .confirmed_by_user();
    let id = request.request_id().unwrap().to_owned();
    let call = rig.spawn_call(request);
    let (sent, mut stream) = session.next_call().await;
    assert_eq!(sent.request_id.as_deref(), Some(id.as_str()));
    assert_eq!(
        sent.confirmation,
        Some(Confirmation::for_call(&id, name, &args))
    );
    write(
        &mut stream,
        &Reply::Done { value: json!(null) },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(guard("the call", call).await.unwrap(), Ok(json!(null)));
    rig.link.stop().await;
}

#[tokio::test]
async fn a_welcome_of_another_minor_app_version_stops_with_version() {
    for computer_app in ["0.3.0", "0.1.9"] {
        let side = wire::app_version_side(PHONE_APP, computer_app)
            .unwrap()
            .unwrap();
        let mut rig = rig(None, vec![Plan::Accept]);
        let mut computer = rig.accepted.next().await;
        let (_control, _events) = computer.welcome_as("boot-1", computer_app).await;
        let state = rig
            .state("stopped", |state| {
                matches!(state, LinkState::Stopped { .. })
            })
            .await;
        assert_eq!(
            state,
            LinkState::Stopped {
                reason: Reason::Version { side }
            },
            "{computer_app}"
        );
        assert_eq!(computer.conn.phone_code(), Some(CloseCode::Version.code()));
        assert!(rig.events.try_recv().is_err(), "no Welcome event");
        rig.link.stop().await;
    }
}

#[tokio::test]
async fn a_close_code_on_the_relay_dial_is_final() {
    let rig = rig(
        Some(RELAY),
        vec![Plan::Fail(Ending::Closed {
            code: u64::from(CloseCode::NotPaired.code()),
            reason: Vec::new(),
        })],
    );
    let state = rig
        .state("stopped", |state| {
            matches!(state, LinkState::Stopped { .. })
        })
        .await;
    assert_eq!(
        state,
        LinkState::Stopped {
            reason: Reason::NotPaired
        }
    );
    turns(100).await;
    assert_eq!(rig.net.routes(), [Route::Relay(RELAY.to_owned())]);
    rig.link.stop().await;
}

#[tokio::test]
async fn a_call_stream_that_ends_with_no_reply_while_the_connection_lives_ends_the_change() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let change = rig.spawn_call(change_request());
    let (_call, stream) = session.next_call().await;
    // The computer ends the stream with no reply; the connection lives on.
    drop(stream);
    rig.sleepers(1).await;
    assert_eq!(rig.clock.waits(), [CLOSE_CODE_WAIT]);
    assert!(!change.is_finished());
    rig.clock.advance(CLOSE_CODE_WAIT);
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    turns(100).await;
    assert!(session.computer.try_accept_bi().is_none());
    assert!(session.computer.conn.ending().is_none());
    rig.link.stop().await;
}

#[tokio::test]
async fn close_code_0_tries_again_with_the_back_off_and_only_a_welcome_resets_it() {
    let mut rig = rig(None, vec![Plan::Accept]);
    // Three connections that the computer closes with code 0 after the
    // `Hello`, before a `Welcome`: the waits double.
    let mut waits = Vec::new();
    for _ in 0..3 {
        let mut computer = rig.accepted.next().await;
        let mut control = computer.accept_bi().await;
        let _: wire::FromPhone = read(&mut control, wire::CONTROL_FRAME_MAX).await;
        computer.close(0, b"");
        let state = rig
            .state("retrying", |state| {
                matches!(state, LinkState::Retrying { .. })
            })
            .await;
        let LinkState::Retrying {
            reason,
            next_try_at,
        } = state
        else {
            unreachable!()
        };
        assert_eq!(reason, Reason::Stopping { update: false });
        let wait = next_try_at - rig.clock.now_ms();
        waits.push(wait / 1000);
        rig.net.plan([Plan::Accept]);
        rig.sleepers(1).await;
        rig.clock
            .advance(Duration::from_millis(u64::try_from(wait).unwrap()));
    }
    assert_eq!(waits, [1, 2, 4]);
    // A `Welcome`, then code 0 again: the wait starts again at 1 s.
    let session = rig.connect("boot-1").await;
    session.computer.close(0, b"");
    let state = rig
        .state("retrying", |state| {
            matches!(state, LinkState::Retrying { .. })
        })
        .await;
    let LinkState::Retrying { next_try_at, .. } = state else {
        unreachable!()
    };
    assert_eq!(next_try_at - rig.clock.now_ms(), 1_000);
    rig.link.stop().await;

    // `Replaced` stops, also with no `Welcome` before it.
    let mut rig = self::rig(None, vec![Plan::Accept]);
    let mut computer = rig.accepted.next().await;
    let mut control = computer.accept_bi().await;
    let _: wire::FromPhone = read(&mut control, wire::CONTROL_FRAME_MAX).await;
    computer.close(u64::from(CloseCode::Replaced.code()), b"");
    let state = rig
        .state("stopped", |state| {
            matches!(state, LinkState::Stopped { .. })
        })
        .await;
    assert_eq!(
        state,
        LinkState::Stopped {
            reason: Reason::Replaced
        }
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn a_poke_or_a_network_change_during_a_failed_dial_tries_again_at_once() {
    for network in [true, false] {
        // Four tries fail at once, so that the wait has grown to 16 s.
        let rig = rig(
            None,
            vec![
                Plan::Fail(Ending::Lost),
                Plan::Fail(Ending::Lost),
                Plan::Fail(Ending::Lost),
                Plan::Fail(Ending::Lost),
            ],
        );
        for _ in 0..4 {
            rig.sleepers(1).await;
            let wait = rig.clock.waits()[0];
            rig.clock.advance(wait);
            turns(50).await;
        }
        // The fifth try hangs: a dial of 20 s.
        rig.sleepers(1).await;
        assert_eq!(rig.clock.waits(), [wire::DIAL_WITH_LOOKUP]);
        let dials = rig.net.routes().len();
        // The network changes, or the app comes to the front, during the dial.
        if network {
            rig.link.network_changed().await;
        } else {
            rig.link.poke();
        }
        turns(50).await;
        // The dial ends with no answer: the next try starts at once, with no
        // wait of 16 s.
        rig.net.plan([Plan::Hang]);
        rig.clock.advance(wire::DIAL_WITH_LOOKUP);
        guard("a try at once", async {
            while rig.net.routes().len() == dials {
                turns(1).await;
            }
        })
        .await;
        assert_eq!(rig.net.routes().len(), dials + 1);
        rig.link.stop().await;
    }

    // A poke during a dial that ends with a close code that stops does not
    // undo the stop.
    let (net, _accepted) = StandIn::new([1; 32]);
    let clock = ManualClock::new(START);
    let (link, _events) = Link::start(
        LinkConfig {
            computer: COMPUTER,
            relay: Some(RELAY.to_owned()),
            app_version: PHONE_APP.to_owned(),
        },
        Arc::new(net.clone()),
        clock.clone(),
    );
    // The relay dial hangs (no plan), and the app comes to the front.
    assert!(clock.until_sleepers(1).await);
    link.poke();
    turns(20).await;
    // The dial with the lookup gets a close code that stops.
    net.plan([Plan::Fail(Ending::Closed {
        code: u64::from(CloseCode::RemoteOff.code()),
        reason: Vec::new(),
    })]);
    clock.advance(wire::DIAL_WITH_RELAY);
    let mut state = link.state();
    guard(
        "stopped",
        state.wait_for(|state| matches!(state, LinkState::Stopped { .. })),
    )
    .await
    .unwrap();
    turns(200).await;
    assert_eq!(net.routes().len(), 2, "the poke undid the stop");
    assert!(matches!(
        *link.state().borrow(),
        LinkState::Stopped {
            reason: Reason::RemoteOff
        }
    ));
    link.stop().await;
}

#[tokio::test]
async fn an_open_change_is_out_again_before_the_app_hears_the_welcome() {
    // Review of the phone design, P2-1: the app gives its UI a
    // `core://resync` for the `Welcome`, so each open change must be on the
    // wire again first. Else a read of the UI can come before the change.
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    // The frame is larger than the buffer of the test pipe (1 MiB), so its
    // write ends only when the computer reads it. The app must not hear the
    // Welcome before that.
    let args = json!({ "text": "a".repeat(2 << 20) });
    let request = CallRequest::new(phone_command(Effect::Change, &[], &args), args).unwrap();
    let change = rig.spawn_call(request);
    let (first, _stream) = session.next_call().await;
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    rig.net.plan([Plan::Accept]);
    rig.sleepers(2).await;
    rig.clock.advance(wire::RETRY_FIRST);
    let mut computer = rig.accepted.next().await;
    let (_control, _events) = computer.welcome("boot-1").await;
    turns(50).await;
    assert!(
        rig.events.try_recv().is_err(),
        "the app heard the Welcome before the open change was out again"
    );
    let mut stream = computer
        .try_accept_bi()
        .expect("the open change goes again before the Welcome event");
    let again: Call = read(&mut stream, CALL_FRAME_MAX).await;
    assert_eq!(again, first);
    rig.welcome_event().await;
    write(
        &mut stream,
        &Reply::Done {
            value: json!("done"),
        },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(
        guard("the change", change).await.unwrap(),
        Ok(json!("done"))
    );
    rig.link.stop().await;
}

#[tokio::test]
async fn arguments_over_four_mib_never_leave_the_phone() {
    // Review of the phone design, P3-2: the limit is on the arguments
    // (`wire::CALL_ARGS_MAX`), not only on the frame.
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    // The JSON of the arguments is the text and 11 bytes: `{"text":"…"}`.
    let over = "a".repeat(wire::CALL_ARGS_MAX - 11 + 1);
    let args = json!({ "text": over });
    assert_eq!(
        serde_json::to_vec(&args).unwrap().len(),
        wire::CALL_ARGS_MAX + 1
    );
    let request = CallRequest::new(phone_command(Effect::Change, &[], &args), args).unwrap();
    assert_eq!(
        guard("the refusal", rig.link.call(request)).await,
        Err(CallError::TooLarge)
    );
    turns(50).await;
    assert!(session.computer.try_accept_bi().is_none());
    // At the limit, the call goes.
    let at = "a".repeat(wire::CALL_ARGS_MAX - 11);
    let args = json!({ "text": at });
    let request = CallRequest::new(phone_command(Effect::Change, &[], &args), args).unwrap();
    let call = rig.spawn_call(request);
    let (_sent, mut stream) = session.next_call().await;
    write(
        &mut stream,
        &Reply::Done { value: json!(null) },
        REPLY_FRAME_MAX,
    )
    .await;
    assert_eq!(guard("the call", call).await.unwrap(), Ok(json!(null)));
    rig.link.stop().await;
}

/// Round 2 review of PR #600 (R2-P2-1): the life of an open change counts
/// from its first send, not from the last loss of a connection. Connections
/// that come back and break again do not make it longer, so the phone never
/// sends it again after the computer could forget it (section 6.4).
#[tokio::test]
async fn connections_that_come_and_go_do_not_make_the_life_of_a_change_longer() {
    let mut rig = rig(None, vec![Plan::Accept]);
    let mut session = rig.connect("boot-1").await;
    let start = rig.clock.now_ms();
    let change = rig.spawn_call(change_request());
    let (first, _stream) = session.next_call().await;
    // Three breaks, each one with a new connection before 5 minutes with
    // no connection: at 2, 4 and 5 minutes from the first send.
    for at in [120_000_i64, 240_000, 299_000] {
        session.computer.lose();
        rig.state("retrying", |state| {
            matches!(state, LinkState::Retrying { .. })
        })
        .await;
        rig.net.plan([Plan::Accept]);
        let now = rig.clock.now_ms();
        rig.clock.advance(Duration::from_millis(
            u64::try_from(at - (now - start)).unwrap(),
        ));
        rig.link.poke();
        session = rig.connect("boot-1").await;
        let (again, _stream) = session.next_call().await;
        assert_eq!(again, first, "the same change at {at} ms");
        assert!(!change.is_finished());
    }
    // A break at 5 min 0.5 s, and a new connection at once: the life ended,
    // so the change ends with no known outcome and does not go again.
    rig.clock.advance(Duration::from_millis(1_500));
    session.computer.lose();
    rig.state("retrying", |state| {
        matches!(state, LinkState::Retrying { .. })
    })
    .await;
    rig.net.plan([Plan::Accept]);
    rig.link.poke();
    let result = guard("the change", change).await.unwrap();
    assert_eq!(result, Err(CallError::OutcomeUnknown));
    let mut computer = rig.accepted.next().await;
    let (_control, _events) = computer.welcome("boot-1").await;
    rig.welcome_event().await;
    turns(100).await;
    assert!(computer.try_accept_bi().is_none());
    rig.link.stop().await;
}
