//! The guardrails of PRD 7.5 through the real hub (`docs/design-m2.md`,
//! section 5.5; issue #220).
//!
//! Each test runs the real hub task on a temporary database, with a manual
//! wall clock that the hub and the store share, a recording `SupervisorLink` and a recording event sink. The
//! test plays the supervisor: it claims, writes turn rows and finishes
//! inputs through the public API, as the member actor does with a
//! `FakeDriver`. No test needs a CLI, and no test waits for real time: the
//! time-based guardrails move the manual clock.
//!
//! The pure rules of each guardrail have their own tests in
//! `src/hub/guardrails.rs`.
//!

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::clock::{SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, HubOptions, PostOrigin, SupervisorLink, spawn_hub_with,
};
use ai_chatrooms::model::{
    DecisionDraft, DeliveryState, Hold, HoldReason, InputId, Member, MemberId, MemberKind,
    MemberState, MemberStatus, MessageDraft, MessageKind, NewAgent, NewRoom, PauseReason,
    ProviderId, Room, RoomAction, RoomEventKind, RoomPatch, RoomSettings, RoomState, Route,
    RoutingState, Seq, SessionId, SessionOrigin, TurnId, TurnTrigger, UnixMillis,
};
use ai_chatrooms::store::{DATABASE_FILE, InputOutcome, NewTurn, RecoveryReport, Store};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const HOUR: UnixMillis = 3_600_000;

/// A wall clock that moves only when the test moves it. A sleep ends when
/// the test moves the time to its end or later.
struct ManualClock {
    now: watch::Sender<UnixMillis>,
}

impl ManualClock {
    fn new(now: UnixMillis) -> Arc<Self> {
        Arc::new(Self {
            now: watch::Sender::new(now),
        })
    }

    fn advance(&self, by: UnixMillis) {
        self.now.send_modify(|now| *now += by);
    }

    fn set(&self, at: UnixMillis) {
        self.now.send_modify(|now| *now = (*now).max(at));
    }
}

impl WallClock for ManualClock {
    fn now(&self) -> UnixMillis {
        *self.now.borrow()
    }

    fn sleep_until(
        &self,
        at: UnixMillis,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let mut now = self.now.subscribe();
        Box::pin(async move {
            // The sender lives as long as the clock, and the clock as long
            // as the hub. An error thus ends the sleep.
            let _ = now.wait_for(|now| *now >= at).await;
        })
    }
}

/// The wakes of the hub, in order.
#[derive(Default)]
struct Link {
    wakes: Mutex<Vec<MemberId>>,
}

impl Link {
    fn take_wakes(&self) -> Vec<MemberId> {
        std::mem::take(&mut *self.wakes.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The count of wakes now.
    fn len(&self) -> usize {
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Forgets the wakes of `member` after the first `from` wakes.
    fn forget_after(&self, from: usize, member: &MemberId) {
        let mut wakes = self.wakes.lock().unwrap_or_else(PoisonError::into_inner);
        let mut index = 0;
        wakes.retain(|wake| {
            index += 1;
            index <= from || wake != member
        });
    }
}

/// The moderator of a room of [`Harness::new`]. M5 (`docs/design-m5.md`,
/// section 13.1): each room has a moderator.
const MODERATOR: &str = "lead";

impl SupervisorLink for Link {
    fn member_added(&self, _member: MemberId) {}

    fn wake(&self, member: MemberId) {
        self.wakes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(member);
    }

    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    clock: Arc<ManualClock>,
    link: Arc<Link>,
    sink: Arc<RecordingSink>,
    hub: HubHandle,
    task: JoinHandle<()>,
    room: Room,
}

fn spawn(
    store: &Store,
    clock: &Arc<ManualClock>,
    link: &Arc<Link>,
    sink: &Arc<RecordingSink>,
    writer: ai_chatrooms::store::HubWriter,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(
        writer,
        store.clone(),
        Arc::clone(link) as Arc<dyn SupervisorLink>,
        Arc::clone(sink) as Arc<dyn EventSink>,
        HubOptions {
            clock: Arc::clone(clock) as Arc<dyn WallClock>,
        },
    )
}

/// Opens the store in `dir` with the clock of the hub.
async fn open_store(dir: &Path, clock: &Arc<ManualClock>) -> Store {
    Store::open_with_clock(
        &dir.join(DATABASE_FILE),
        Arc::clone(clock) as Arc<dyn WallClock>,
    )
    .await
    .unwrap()
}

impl Harness {
    /// A running room with these agents, the moderator [`MODERATOR`] and
    /// these settings. Each agent is `idle`.
    async fn new(agents: &[&str], settings: RoomSettings) -> Self {
        Self::with_moderator(agents, None, settings).await
    }

    /// `moderator` names the agent that moves to `NewRoom::moderator`
    /// (`NewRoom::upgraded`). With `None` the room gets the moderator
    /// [`MODERATOR`]. Each agent and the moderator is `idle`.
    async fn with_moderator(
        agents: &[&str],
        moderator: Option<&str>,
        settings: RoomSettings,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The hub and the store use the same manual clock: one time source
        // for the guardrails and for `created_at` and `started_at`.
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let writer = store.take_hub_writer().unwrap();
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, task) = spawn(&store, &clock, &link, &sink, writer);
        let mut names = agents.to_vec();
        if moderator.is_none() {
            names.push(MODERATOR);
        }
        let moderator = moderator.or(Some(MODERATOR));
        let spec = NewRoom {
            full_auto: false,
            name: "guardrails".into(),
            brief: String::new(),
            repo_path: dir.path().to_string_lossy().into_owned(),
            base_branch: None,
            settings,
            agents: names
                .iter()
                .map(|name| NewAgent {
                    about: String::new(),
                    name: (*name).into(),
                    role: "implementer".into(),
                    provider: ProviderId::from("fake"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    is_moderator: moderator == Some(*name),
                    worktree: false,
                    permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
            moderator: None,
        }
        .upgraded();
        let snapshot = hub.create_room(spec).await.unwrap();
        let room = store.room(&snapshot.room.id).await.unwrap().unwrap();
        let h = Self {
            dir,
            store,
            clock,
            link,
            sink,
            hub,
            task,
            room,
        };
        for name in names {
            h.status(name, MemberState::Idle).await;
        }
        h.link.take_wakes();
        h.sink.take();
        h
    }

    /// A crash and a start of the core: the hub stops, a new store opens the
    /// same database, `recover` runs, and a new hub starts (design 4.4).
    async fn restart(&mut self) -> RecoveryReport {
        self.hub.shutdown().await;
        (&mut self.task).await.unwrap();
        self.store.close().await;
        self.store = open_store(self.dir.path(), &self.clock).await;
        let mut writer = self.store.take_hub_writer().unwrap();
        let report = writer.recover().await.unwrap();
        let (hub, task) = spawn(&self.store, &self.clock, &self.link, &self.sink, writer);
        self.hub = hub;
        self.task = task;
        report
    }

    async fn member(&self, name: &str) -> Member {
        self.store
            .members(&self.room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
    }

    async fn id(&self, name: &str) -> MemberId {
        self.member(name).await.id
    }

    async fn room_row(&self) -> Room {
        self.store.room(&self.room.id).await.unwrap().unwrap()
    }

    async fn status(&self, name: &str, state: MemberState) {
        let id = self.id(name).await;
        self.hub
            .set_member_status(id, MemberStatus::new(state))
            .await
            .unwrap();
    }

    async fn human_post(&self, to: &[&str], body: &str) -> Result<Seq, HubError> {
        let origin = PostOrigin::Human {
            room: self.room.id.clone(),
        };
        self.hub
            .post(origin, draft(to, body))
            .await
            .map(|receipt| receipt.seq)
    }

    /// A post of the agent `from`. M5 (`docs/design-m5.md`, section 4.1): a
    /// message of an agent to another agent waits at the gate (rule 6). The
    /// guardrails are the subject here, not the gate: so the moderator
    /// allows such a message at once ([`Self::pass_the_gate`]). A message to
    /// nobody stays at the gate.
    async fn agent_post(&self, from: &str, to: &[&str], body: &str) -> Result<Seq, HubError> {
        let origin = PostOrigin::Member(self.id(from).await);
        let seq = self
            .hub
            .post(origin, draft(to, body))
            .await
            .map(|receipt| receipt.seq)?;
        if !to.is_empty() && self.message(seq).await.routing_state == RoutingState::NeedsRouting {
            self.pass_the_gate(seq).await;
        }
        Ok(seq)
    }

    /// The gate decision `allow` of the moderator for `seq`, in a turn of
    /// the moderator: a claim, the decision and a finish. The wakes of the
    /// moderator in this flow are forgotten: the gate tests check them
    /// (`tests/hub_gate.rs`).
    async fn pass_the_gate(&self, seq: Seq) {
        let moderator = self.moderator().await;
        let before = self.link.len();
        let input = format!("gate-{seq}");
        let Claim::Batch(batch) = self.claim(&moderator.name, &input).await else {
            panic!("the moderator gets the gate item {seq}");
        };
        assert!(batch.items.iter().any(|item| item.seq == seq));
        self.hub
            .decide(
                PostOrigin::Member(moderator.id.clone()),
                self.room.id.clone(),
                seq,
                DecisionDraft::Allow,
            )
            .await
            .unwrap();
        self.finish(&moderator.name, &input).await;
        self.link.forget_after(before, &moderator.id);
    }

    async fn moderator(&self) -> Member {
        self.store
            .members(&self.room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.is_moderator && member.removed_at.is_none())
            .unwrap()
    }

    async fn claim(&self, name: &str, input: &str) -> Claim {
        let id = self.id(name).await;
        self.hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
    }

    /// The end of a delivery turn that started: `Done` with a turn ID.
    async fn finish(&self, name: &str, input: &str) {
        let id = self.id(name).await;
        self.hub
            .finish_inputs(
                id,
                vec![InputId::from(input)],
                Some(TurnId::from(format!("turn-{input}"))),
                InputOutcome::Done,
            )
            .await
            .unwrap();
    }

    /// A full delivery turn: claim, then finish. Returns the count of items.
    async fn turn(&self, name: &str, input: &str) -> usize {
        let Claim::Batch(batch) = self.claim(name, input).await else {
            panic!("{name} gets a batch for {input}");
        };
        self.finish(name, input).await;
        batch.items.len()
    }

    async fn message(&self, seq: Seq) -> ai_chatrooms::model::Message {
        self.store
            .messages(&self.room.id, Some(seq - 1), 1, None)
            .await
            .unwrap()
            .remove(0)
    }

    async fn room_events(&self) -> Vec<RoomEventKind> {
        self.store
            .room_events(&self.room.id, None, 1_000)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// Writes `count` turn rows of the member, as the supervisor does at
    /// each `TurnStarted`. The triggers change from row to row: each turn
    /// counts for the turn rate (PRD 7.5).
    async fn write_turn_starts(&self, name: &str, count: usize) {
        let member = self.id(name).await;
        let supervisor = self.store.supervisor();
        let session = supervisor
            .open_session(
                &member,
                &SessionId::from(format!("session-{name}")),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        for index in 0..count {
            supervisor
                .begin_turn(&NewTurn {
                    id: TurnId::from(format!("rate-{name}-{index}")),
                    member: member.clone(),
                    session: session.clone(),
                    trigger: TRIGGERS[index % TRIGGERS.len()],
                    input: String::new(),
                })
                .await
                .unwrap();
        }
    }

    fn quiet_changes(&self) -> Vec<bool> {
        self.sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::RoomChanged(summary) => Some(summary.quiet),
                _ => None,
            })
            .collect()
    }
}

/// The triggers of [`Harness::write_turn_starts`]: a first turn, a delivery
/// turn, a turn that the CLI started, and the others.
const TRIGGERS: [TurnTrigger; 6] = [
    TurnTrigger::Start,
    TurnTrigger::Delivery,
    TurnTrigger::Cli,
    TurnTrigger::Compact,
    TurnTrigger::Handoff,
    TurnTrigger::Human,
];

fn draft(to: &[&str], body: &str) -> MessageDraft {
    MessageDraft {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        body: body.into(),
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

fn held(reason: HoldReason, until: Option<UnixMillis>) -> Claim {
    Claim::Held(Hold { reason, until })
}

// ---------------------------------------------------------------------------
// Depth cap

/// A ping-pong of `a` and `b` up to a message over the cap of 2. Returns the
/// `seq` of the capped message.
async fn reach_the_depth_cap(h: &Harness) -> Seq {
    h.human_post(&["a"], "start").await.unwrap(); // depth 0
    let Claim::Batch(_) = h.claim("a", "a1").await else {
        panic!("a gets the human message");
    };
    let one = h.agent_post("a", &["b"], "one").await.unwrap(); // depth 1
    h.finish("a", "a1").await;
    assert_eq!(h.message(one).await.depth, 1);
    let Claim::Batch(_) = h.claim("b", "b1").await else {
        panic!("b gets one");
    };
    let two = h.agent_post("b", &["a"], "two").await.unwrap(); // depth 2
    h.finish("b", "b1").await;
    // M5: the gate decision `allow` makes the message `routed`.
    assert_eq!(h.message(two).await.routing_state, RoutingState::Routed);
    let Claim::Batch(_) = h.claim("a", "a2").await else {
        panic!("a gets two");
    };
    h.link.take_wakes();
    let three = h.agent_post("a", &["b"], "three").await.unwrap(); // depth 3
    h.finish("a", "a2").await;

    let message = h.message(three).await;
    assert_eq!(message.depth, 3);
    assert_eq!(message.routing_state, RoutingState::Capped);
    assert!(
        h.store
            .deliveries(&h.room.id, three)
            .await
            .unwrap()
            .is_empty(),
        "a capped message has no delivery"
    );
    assert!(h.link.take_wakes().is_empty(), "no member gets a wake");
    assert!(matches!(h.claim("b", "b2").await, Claim::Nothing));
    assert!(h.room_events().await.contains(&RoomEventKind::DepthCapped {
        seq: three,
        depth: 3,
        cap: 2,
    }));
    three
}

fn cap_of(cap: u32) -> RoomSettings {
    RoomSettings {
        depth_cap: Some(cap),
        ..RoomSettings::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_over_the_depth_cap_is_stored_capped_with_no_delivery() {
    let h = Harness::new(&["a", "b"], cap_of(2)).await;
    reach_the_depth_cap(&h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_over_the_depth_cap_is_stored_with_no_delivery_and_continue_delivers_it_at_depth_0()
 {
    let h = Harness::new(&["a", "b"], cap_of(2)).await;
    let seq = reach_the_depth_cap(&h).await;
    h.hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    let message = h.message(seq).await;
    assert_eq!(message.depth, 0);
    // M5 (`docs/design-m5.md`, section 16, "Continue"): Continue of a capped
    // message of an agent for an agent is the gate decision `allow` of the
    // human, so the message is `routed`.
    assert_eq!(message.routing_state, RoutingState::Routed);
    let deliveries = h.store.deliveries(&h.room.id, seq).await.unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].recipient, h.id("b").await);
    assert_eq!(h.link.take_wakes(), [h.id("b").await]);
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::Continued { seq })
    );
}

// ---------------------------------------------------------------------------
// Turns per agent per hour

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_31st_turn_in_an_hour_is_held_until_the_oldest_turn_is_an_hour_old() {
    let h = Harness::new(&["a"], RoomSettings::default()).await;
    assert_eq!(RoomSettings::default().turns_per_agent_per_hour, Some(30));
    h.write_turn_starts("a", 30).await;
    let a = h.id("a").await;
    let starts = h.store.turn_starts(&a, 0).await.unwrap();
    let oldest = starts[0];
    h.human_post(&["a"], "the 31st").await.unwrap();

    let until = oldest + HOUR;
    assert_eq!(
        h.claim("a", "i1").await,
        held(HoldReason::TurnLimit, Some(until))
    );
    let limit_hit = RoomEventKind::TurnLimitHit {
        member: a.clone(),
        limit: 30,
        until,
    };
    assert_eq!(h.room_events().await, std::slice::from_ref(&limit_hit));
    // The hold wrote nothing else: the delivery is still pending.
    let delivery = &h.store.deliveries(&h.room.id, 1).await.unwrap()[0];
    assert_eq!(delivery.state, DeliveryState::Pending);

    // The supervisor shows the hold. A second claim in the same episode
    // adds no second event.
    let mut status = MemberStatus::new(MemberState::Held);
    status.hold = Some(Hold {
        reason: HoldReason::TurnLimit,
        until: Some(until),
    });
    h.hub.set_member_status(a.clone(), status).await.unwrap();
    assert_eq!(
        h.claim("a", "i2").await,
        held(HoldReason::TurnLimit, Some(until))
    );
    assert_eq!(h.room_events().await, std::slice::from_ref(&limit_hit));

    // One millisecond before `until` the claim is still held; at `until` the
    // oldest turn is one hour old and the claim takes the delivery.
    h.clock.set(until - 1);
    assert!(matches!(h.claim("a", "i3").await, Claim::Held(_)));
    h.clock.set(until);
    assert!(h.claim("a", "i4").await.is_batch());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_raised_turn_limit_and_a_wake_free_a_held_claim() {
    let settings = RoomSettings {
        turns_per_agent_per_hour: Some(2),
        ..RoomSettings::default()
    };
    let h = Harness::new(&["a"], settings).await;
    h.write_turn_starts("a", 2).await;
    h.human_post(&["a"], "the third").await.unwrap();
    assert!(matches!(h.claim("a", "i1").await, Claim::Held(_)));
    let patch = RoomPatch {
        brief: None,
        settings: Some(RoomSettings {
            turns_per_agent_per_hour: Some(3),
            ..settings
        }),
    };
    h.hub.update_room(h.room.id.clone(), patch).await.unwrap();
    assert!(h.link.take_wakes().contains(&h.id("a").await));
    assert!(h.claim("a", "i2").await.is_batch());
}

/// Issue #447, "Done when": the user sets the turns per hour of a room to
/// no limit, and the room runs past the old limit with no pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_turn_limit_an_agent_runs_past_the_old_limit_with_no_hold() {
    let settings = RoomSettings::default();
    let h = Harness::new(&["a"], settings).await;
    // 601 turns in the last hour, more than the highest limit: the default
    // limit holds the next one.
    h.write_turn_starts("a", 601).await;
    h.human_post(&["a"], "one more").await.unwrap();
    assert!(matches!(h.claim("a", "i1").await, Claim::Held(_)));
    let patch = RoomPatch {
        brief: None,
        settings: Some(RoomSettings {
            turns_per_agent_per_hour: None,
            ..settings
        }),
    };
    h.hub.update_room(h.room.id.clone(), patch).await.unwrap();
    assert!(h.link.take_wakes().contains(&h.id("a").await));
    assert!(h.claim("a", "i2").await.is_batch());
    h.finish("a", "i2").await;
    // The next turns start too, and the room stays `running`.
    h.human_post(&["a"], "and one more").await.unwrap();
    assert!(h.claim("a", "i3").await.is_batch());
    assert_eq!(h.room_row().await.state, RoomState::Running);
    // The only hold was the one of the old limit.
    let hits = h
        .room_events()
        .await
        .into_iter()
        .filter(|kind| matches!(kind, RoomEventKind::TurnLimitHit { .. }))
        .count();
    assert_eq!(hits, 1);
}

/// Issue #447: with no depth cap, a chain of replies deeper than the old
/// cap is delivered.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_depth_cap_a_chain_deeper_than_the_old_cap_is_delivered() {
    let settings = RoomSettings {
        depth_cap: None,
        ..RoomSettings::default()
    };
    let h = Harness::new(&["a", "b"], settings).await;
    h.human_post(&["a"], "start").await.unwrap(); // depth 0
    let old_cap = RoomSettings::default().depth_cap.unwrap();
    let mut from = "a";
    let mut to = "b";
    for hop in 1..=old_cap + 2 {
        let input = format!("{from}{hop}");
        assert!(h.claim(from, &input).await.is_batch(), "hop {hop}");
        let seq = h
            .agent_post(from, &[to], &format!("hop {hop}"))
            .await
            .unwrap();
        h.finish(from, &input).await;
        let message = h.message(seq).await;
        assert_eq!(message.depth, hop);
        assert_ne!(message.routing_state, RoutingState::Capped, "hop {hop}");
        std::mem::swap(&mut from, &mut to);
    }
    assert!(h.claim(from, "last").await.is_batch());
    assert!(
        !h.room_events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::DepthCapped { .. }))
    );
}

// ---------------------------------------------------------------------------
// Concurrent turns per room

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fourth_claim_waits_and_the_end_of_a_turn_wakes_it() {
    let h = Harness::new(&["a", "b", "c", "d"], RoomSettings::default()).await;
    h.human_post(&["all"], "go").await.unwrap();
    h.link.take_wakes();
    for (name, input) in [("a", "a1"), ("b", "b1"), ("c", "c1")] {
        assert!(h.claim(name, input).await.is_batch(), "{name}");
    }
    assert_eq!(h.claim("d", "d1").await, held(HoldReason::RoomBusy, None));
    // A held claim writes nothing.
    let deliveries = h.store.deliveries(&h.room.id, 1).await.unwrap();
    let d = h.id("d").await;
    assert!(
        deliveries
            .iter()
            .any(|delivery| delivery.recipient == d && delivery.state == DeliveryState::Pending)
    );
    assert!(h.link.take_wakes().is_empty());

    // The end of a turn frees a slot and wakes the first waiter.
    h.finish("b", "b1").await;
    assert_eq!(h.link.take_wakes(), std::slice::from_ref(&d));
    assert!(h.claim("d", "d2").await.is_batch());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_turns_and_turns_of_the_cli_take_no_slot() {
    let h = Harness::new(&["a", "b", "c", "d"], RoomSettings::default()).await;
    // Three agents run a turn with no delivery: a first turn (`starting`)
    // and turns that the CLI started (`running`, with a turn row).
    h.status("a", MemberState::Starting).await;
    h.status("b", MemberState::Running).await;
    h.status("c", MemberState::Running).await;
    h.write_turn_starts("b", 1).await;
    h.write_turn_starts("c", 1).await;
    h.human_post(&["d"], "go").await.unwrap();
    assert!(h.claim("d", "d1").await.is_batch());
}

/// Issue #447: with no concurrency limit, each agent of the room claims at
/// once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_no_concurrency_limit_each_agent_runs_at_once() {
    let names = ["a", "b", "c", "d", "e", "f"];
    let settings = RoomSettings {
        concurrent_turns: None,
        ..RoomSettings::default()
    };
    let h = Harness::new(&names, settings).await;
    h.human_post(&["all"], "go").await.unwrap();
    for name in names {
        assert!(
            h.claim(name, &format!("{name}1")).await.is_batch(),
            "{name}"
        );
    }
}

// ---------------------------------------------------------------------------
// Room turn budget

fn budget_of(budget: u32) -> RoomSettings {
    RoomSettings {
        turn_budget: Some(budget),
        ..RoomSettings::default()
    }
}

/// Uses a budget of 2 with two turns of `a`, then a third post pauses the
/// room at the claim.
async fn use_the_budget(h: &Harness) {
    for (index, input) in ["a1", "a2"].iter().enumerate() {
        h.human_post(&["a"], &format!("task {index}"))
            .await
            .unwrap();
        assert_eq!(h.turn("a", input).await, 1);
    }
    assert_eq!(h.room_row().await.turns_used, 2);
    h.human_post(&["a"], "task 3").await.unwrap();
    h.sink.take();
    assert_eq!(h.claim("a", "a3").await, held(HoldReason::RoomPaused, None));
    let room = h.room_row().await;
    assert_eq!(room.state, RoomState::Paused);
    assert_eq!(room.pause_reason, Some(PauseReason::TurnBudget));
    assert_eq!(room.turns_used, 2, "a held claim counts no turn");
    assert!(h.room_events().await.contains(&RoomEventKind::Paused {
        reason: PauseReason::TurnBudget,
    }));
    assert!(h.sink.take().iter().any(|event| matches!(
        event,
        UiEvent::RoomChanged(summary) if summary.state == RoomState::Paused
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_room_pauses_when_the_turn_budget_is_used() {
    let h = Harness::new(&["a", "b"], budget_of(2)).await;
    use_the_budget(&h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_room_pauses_when_the_turn_budget_is_used_and_resume_needs_a_higher_budget() {
    let h = Harness::new(&["a", "b"], budget_of(2)).await;
    use_the_budget(&h).await;
    assert!(matches!(
        h.hub
            .set_room_state(h.room.id.clone(), RoomAction::Resume)
            .await,
        Err(HubError::TurnBudgetReached { budget: 2 })
    ));
    let patch = RoomPatch {
        brief: None,
        settings: Some(budget_of(3)),
    };
    h.hub.update_room(h.room.id.clone(), patch).await.unwrap();
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Resume)
        .await
        .unwrap();
    assert_eq!(h.room_row().await.state, RoomState::Running);
    assert!(h.claim("a", "a4").await.is_batch());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_turns_reserve_the_budget_and_a_turn_with_no_start_counts_nothing() {
    let h = Harness::new(&["a", "b"], budget_of(1)).await;
    h.human_post(&["a", "b"], "go").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    // The turn of `a` can use the budget: `b` waits for it.
    assert_eq!(h.claim("b", "b1").await, held(HoldReason::RoomBusy, None));
    // The batch of `a` returns with no turn (it did not reach a turn), so
    // it counts nothing, and `b` gets the slot.
    let a = h.id("a").await;
    h.hub
        .finish_inputs(
            a,
            vec![InputId::from("a1")],
            None,
            InputOutcome::Retry {
                count_attempt: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(h.room_row().await.turns_used, 0);
    assert_eq!(h.link.take_wakes().last(), Some(&h.id("b").await));
    assert_eq!(h.turn("b", "b2").await, 1);
    assert_eq!(h.room_row().await.turns_used, 1);
    assert_eq!(h.claim("a", "a2").await, held(HoldReason::RoomPaused, None));
}

/// Issue #244: a rate-limited turn made no progress. The supervisor returns
/// its input with no attempt, so the turn adds nothing to `turns_used`, and
/// the turn rate leaves its row out (design-m2 5.5).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rate_limited_turn_counts_against_no_budget_and_no_turn_rate() {
    let settings = RoomSettings {
        turn_budget: Some(1),
        turns_per_agent_per_hour: Some(1),
        ..RoomSettings::default()
    };
    let h = Harness::new(&["a"], settings).await;
    let a = h.id("a").await;
    h.human_post(&["a"], "go").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    // The turn starts (its row), then fails on a rate limit.
    h.write_turn_starts("a", 1).await;
    assert_eq!(h.store.turn_starts(&a, 0).await.unwrap().len(), 1);
    h.hub
        .finish_inputs(
            a.clone(),
            vec![InputId::from("a1")],
            Some(TurnId::from("rate-a-0")),
            InputOutcome::Retry {
                count_attempt: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(h.room_row().await.turns_used, 0);
    assert!(h.store.turn_starts(&a, 0).await.unwrap().is_empty());

    // The delivery comes again: the budget of 1 and the rate of 1 hold
    // nothing, and the turn that gets it counts.
    assert_eq!(h.turn("a", "a2").await, 1);
    assert_eq!(h.room_row().await.turns_used, 1);
    h.human_post(&["a"], "more").await.unwrap();
    assert_eq!(h.claim("a", "a3").await, held(HoldReason::RoomPaused, None));
}

/// Review of PR #257, P2-2: a `Done` turn and a counted `Retry` made
/// progress. Their rows keep `counted = 1`, so the turn rate counts them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_done_turn_and_a_counted_retry_still_count_for_the_turn_rate() {
    let settings = RoomSettings {
        turns_per_agent_per_hour: Some(3),
        ..RoomSettings::default()
    };
    let h = Harness::new(&["a"], settings).await;
    let a = h.id("a").await;
    h.human_post(&["a"], "one").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    // The rows of the two turns, as the supervisor writes them.
    h.write_turn_starts("a", 2).await;
    h.hub
        .finish_inputs(
            a.clone(),
            vec![InputId::from("a1")],
            Some(TurnId::from("rate-a-0")),
            InputOutcome::Done,
        )
        .await
        .unwrap();
    h.human_post(&["a"], "two").await.unwrap();
    assert!(h.claim("a", "a2").await.is_batch());
    h.hub
        .finish_inputs(
            a.clone(),
            vec![InputId::from("a2")],
            Some(TurnId::from("rate-a-1")),
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(h.store.turn_starts(&a, 0).await.unwrap().len(), 2);
    assert_eq!(h.room_row().await.turns_used, 2);
    // With a limit of 2, the two turns hold the retried delivery.
    let patch = RoomPatch {
        brief: None,
        settings: Some(RoomSettings {
            turns_per_agent_per_hour: Some(2),
            ..settings
        }),
    };
    h.hub.update_room(h.room.id.clone(), patch).await.unwrap();
    assert!(matches!(
        h.claim("a", "a3").await,
        Claim::Held(Hold {
            reason: HoldReason::TurnLimit,
            ..
        })
    ));
}

// ---------------------------------------------------------------------------
// A paused room

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_room_answers_held_room_paused_to_a_claim() {
    let h = Harness::new(&["a", "b", "c"], budget_of(2)).await;
    use_the_budget(&h).await;
    // A post to a paused room is stored and delivered later (design-m2
    // 5.3). `b` has a delivery and `a` still has one: each claim is held.
    h.human_post(&["b"], "in the pause").await.unwrap();
    assert_eq!(h.claim("b", "b1").await, held(HoldReason::RoomPaused, None));
    assert_eq!(h.claim("a", "a4").await, held(HoldReason::RoomPaused, None));
    // A member with nothing pending is not held: nothing waits for it.
    assert_eq!(h.claim("c", "c1").await, Claim::Nothing);
    let b = h.id("b").await;
    let pending = h.store.pending_counts(&h.room.id).await.unwrap();
    assert!(pending.contains(&(b, 1)), "the held delivery stays pending");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_room_that_the_human_paused_holds_each_claim() {
    let h = Harness::new(&["a"], RoomSettings::default()).await;
    h.human_post(&["a"], "go").await.unwrap();
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    assert_eq!(h.claim("a", "a1").await, held(HoldReason::RoomPaused, None));
}

// ---------------------------------------------------------------------------
// Duplicate send

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_body_to_the_same_members_in_60_s_is_refused() {
    let h = Harness::new(&["a", "b", "c"], RoomSettings::default()).await;
    // An agent, in its turn.
    h.human_post(&["a"], "start").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    let first = h.agent_post("a", &["b", "c"], "done").await.unwrap();
    let before = h.room_row().await.next_seq;
    h.clock.advance(12_000);
    // The store stamps `created_at` with the clock of the hub, so the age is
    // exactly the time that the test moved.
    assert_eq!(
        h.message(first).await.created_at,
        h.clock.now() - 12_000,
        "created_at comes from the clock of the hub"
    );
    assert!(matches!(
        h.agent_post("a", &["c", "b"], "done").await,
        Err(HubError::DuplicateSend { seconds: 12 })
    ));
    assert_eq!(h.room_row().await.next_seq, before, "nothing is stored");
    // Another recipient set, another body, another sender: each passes.
    h.agent_post("a", &["b"], "done").await.unwrap();
    h.agent_post("a", &["b", "c"], "done.").await.unwrap();
    h.human_post(&["b", "c"], "done").await.unwrap();
    // After the window, the first message is older and passes.
    h.clock.advance(60_000);
    let again = h.agent_post("a", &["b", "c"], "done").await.unwrap();
    assert!(again > first);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_duplicate_check_applies_to_the_human_too() {
    let h = Harness::new(&["a"], RoomSettings::default()).await;
    h.human_post(&["a"], "please review").await.unwrap();
    assert!(matches!(
        h.human_post(&["a"], "please review").await,
        Err(HubError::DuplicateSend { .. })
    ));
    // `@a` and `a` are the same recipient.
    assert!(matches!(
        h.human_post(&["@a"], "please review").await,
        Err(HubError::DuplicateSend { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_window_of_0_turns_the_duplicate_check_off() {
    let settings = RoomSettings {
        duplicate_window_secs: 0,
        ..RoomSettings::default()
    };
    let h = Harness::new(&["a"], settings).await;
    h.human_post(&["a"], "again").await.unwrap();
    h.human_post(&["a"], "again").await.unwrap();
}

// ---------------------------------------------------------------------------
// Undecided routing

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undecided_message_goes_to_the_human_after_the_timeout() {
    let settings = RoomSettings {
        routing_timeout_secs: 30,
        ..RoomSettings::default()
    };
    let h = Harness::with_moderator(&["mod", "a"], Some("mod"), settings).await;
    h.human_post(&["a"], "start").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    let seq = h.agent_post("a", &[], "who reviews this?").await.unwrap();
    assert_eq!(
        h.message(seq).await.routing_state,
        RoutingState::NeedsRouting
    );

    // One second before the timeout nothing changes.
    h.clock.advance(29_000);
    h.human_post(&["a"], "ping").await.unwrap();
    assert_eq!(
        h.message(seq).await.routing_state,
        RoutingState::NeedsRouting
    );
    // At the timeout the message waits for the human.
    h.clock.advance(1_000);
    // The hub runs the deadline in its own task. The state and the room
    // event are two writes, so the test waits for both.
    let escalated = RoomEventKind::RoutingEscalated { seq };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while h.message(seq).await.routing_state != RoutingState::NeedsHuman
        || !h.room_events().await.contains(&escalated)
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the timeout fires after the manual clock moves"
        );
        tokio::task::yield_now().await;
    }
}

// ---------------------------------------------------------------------------
// Quiet room

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_room_is_quiet_when_each_agent_is_idle_and_nothing_is_pending() {
    let h = Harness::new(&["a", "b"], RoomSettings::default()).await;
    assert!(h.room_row().await.quiet, "each agent is idle");

    // A pending delivery.
    h.human_post(&["a"], "go").await.unwrap();
    assert!(!h.room_row().await.quiet);
    assert_eq!(h.quiet_changes(), [false]);
    // An `in_turn` delivery, also when the agent shows `idle`.
    assert!(h.claim("a", "a1").await.is_batch());
    assert!(!h.room_row().await.quiet);
    h.status("a", MemberState::Running).await;
    h.finish("a", "a1").await;
    // The turn ended, but the agent still runs.
    assert!(!h.room_row().await.quiet);
    h.status("a", MemberState::Idle).await;
    assert!(h.room_row().await.quiet);
    // M5 (`docs/design-m5.md`, section 16): the finish of a counted turn
    // sends `RoomChanged` with the new turn count. Then `a` still runs, so
    // the room is not quiet.
    assert_eq!(h.quiet_changes(), [false, true]);

    // A turn of the CLI with no delivery.
    h.status("b", MemberState::Running).await;
    assert!(!h.room_row().await.quiet);
    h.status("b", MemberState::Idle).await;
    assert!(h.room_row().await.quiet);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_room_is_not_quiet_while_an_agent_starts() {
    let h = Harness::new(&["a"], RoomSettings::default()).await;
    h.status("a", MemberState::Starting).await;
    assert!(!h.room_row().await.quiet);
    assert_eq!(h.quiet_changes(), [false]);
}

// ---------------------------------------------------------------------------
// Closing

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_room_posts_a_proposal_and_only_the_human_closes_the_room() {
    let h = Harness::with_moderator(&["mod", "a"], Some("mod"), RoomSettings::default()).await;
    let moderator = h.id("mod").await;
    let receipt = h
        .hub
        .propose_close(moderator.clone(), "the work is done".into())
        .await
        .unwrap();
    let message = h.message(receipt.seq).await;
    assert_eq!(message.kind, MessageKind::Result);
    assert_eq!(message.from, moderator);
    let human = h
        .store
        .members(&h.room.id)
        .await
        .unwrap()
        .into_iter()
        .find(|member| member.kind == MemberKind::Human)
        .unwrap();
    assert_eq!(message.to, [human.id]);
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::CloseProposed {
                seq: receipt.seq,
                by: moderator.clone(),
            })
    );
    // The proposal does not close the room, and a second one is refused.
    assert_eq!(h.room_row().await.state, RoomState::Running);
    assert!(matches!(
        h.hub
            .propose_close(moderator, "again".into())
            .await,
        Err(HubError::CloseProposalOpen(seq)) if seq == receipt.seq
    ));
    // The human accepts.
    h.hub.answer_close(h.room.id.clone(), true).await.unwrap();
    assert_eq!(h.room_row().await.state, RoomState::Closed);
}

// ---------------------------------------------------------------------------
// The place of the depth cap in the post flow (review of PR #241)

/// Gives `b` and the moderator `m` a turn whose input has depth 1, so that
/// each message they send in it has depth 2, over the cap of 1. M5: `a`
/// sends one message to each receiver. A message to an agent passes the
/// gate in a turn of the moderator, so it comes first; a message to the
/// moderator only is not gated (rule 5).
async fn deep_turns(h: &Harness, receivers: &[&str]) {
    h.human_post(&["a"], "start").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    for name in receivers {
        h.agent_post("a", &[name], &format!("hop to {name}"))
            .await
            .unwrap();
    }
    h.finish("a", "a1").await;
    for name in receivers {
        assert!(
            h.claim(name, &format!("{name}1")).await.is_batch(),
            "{name}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_depth_cap_holds_only_a_message_that_starts_a_turn() {
    let h = Harness::with_moderator(&["a", "b", "m"], Some("m"), cap_of(1)).await;
    deep_turns(&h, &["b", "m"]).await;
    let fyi = MessageDraft {
        kind: Some(MessageKind::Fyi),
        ..draft(&["a"], "status")
    };
    let b = PostOrigin::Member(h.id("b").await);
    let posted = |seq: Result<ai_chatrooms::model::PostReceipt, HubError>| seq.unwrap().seq;
    // Rule 2 (fyi): stored only, not capped.
    let seq = posted(h.hub.post(b.clone(), fyi).await);
    assert_eq!(h.message(seq).await.depth, 2);
    assert_eq!(h.message(seq).await.routing_state, RoutingState::StoredOnly);
    // Rule 2 (the moderator with an empty `to`): stored only, not capped.
    let seq = h.agent_post("m", &[], "a note").await.unwrap();
    assert_eq!(h.message(seq).await.depth, 2);
    assert_eq!(h.message(seq).await.routing_state, RoutingState::StoredOnly);
    // Rule 5 to the human only: no delivery, so not capped (design-m2 5.3;
    // design-m5 4.1).
    let seq = h.agent_post("b", &["human"], "a report").await.unwrap();
    assert_eq!(h.message(seq).await.routing_state, RoutingState::Addressed);
    // Rule 6 to an agent and to nobody: capped before the gate.
    let seq = h.agent_post("b", &["a"], "to a").await.unwrap();
    assert_eq!(h.message(seq).await.routing_state, RoutingState::Capped);
    let seq = h.agent_post("b", &[], "who takes this?").await.unwrap();
    assert_eq!(h.message(seq).await.routing_state, RoutingState::Capped);
    assert!(
        h.store
            .deliveries(&h.room.id, seq)
            .await
            .unwrap()
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// The claim of the moderator and the gate (merge with #219)

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moderator_whose_only_delivery_is_decided_gets_nothing_and_the_room_does_not_pause() {
    let h = Harness::with_moderator(&["m", "a"], Some("m"), budget_of(1)).await;
    // `a` uses the budget in its turn, and asks with an empty `to` (rule 6).
    h.human_post(&["a"], "go").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    let asked = h.agent_post("a", &[], "who reviews this?").await.unwrap();
    h.finish("a", "a1").await;
    assert_eq!(h.room_row().await.turns_used, 1);
    // The human dismisses it: the delivery of the moderator is decided.
    h.hub
        .decide(
            PostOrigin::Human {
                room: h.room.id.clone(),
            },
            h.room.id.clone(),
            asked,
            DecisionDraft::Refuse {
                reason: Some("not needed".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(h.claim("m", "m1").await, Claim::Nothing);
    let room = h.room_row().await;
    assert_eq!(room.state, RoomState::Running);
    assert_eq!(room.pause_reason, None);
    let m = h.id("m").await;
    let deliveries = h.store.deliveries(&h.room.id, asked).await.unwrap();
    let delivery = deliveries
        .iter()
        .find(|delivery| delivery.recipient == m)
        .unwrap();
    assert_eq!(delivery.state, DeliveryState::Done);
    // M5 (`docs/design-m5.md`, section 5.4): the refusal has a decision
    // notice to `a`. It is the only delivery that waits, so the room is not
    // quiet.
    let a = h.id("a").await;
    let pending: Vec<(MemberId, u32)> = h
        .store
        .pending_counts(&h.room.id)
        .await
        .unwrap()
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect();
    assert_eq!(pending, vec![(a, 1)]);
    assert!(!h.room_row().await.quiet, "the decision notice waits");
    // When `a` takes the decision notice (with one more turn in the budget),
    // nothing waits: the room is quiet (review of PR #419, P3-7).
    let settings = RoomSettings {
        turn_budget: Some(2),
        ..h.room_row().await.settings
    };
    h.hub
        .update_room(
            h.room.id.clone(),
            RoomPatch {
                brief: None,
                settings: Some(settings),
            },
        )
        .await
        .unwrap();
    assert!(h.claim("a", "a2").await.is_batch());
    h.finish("a", "a2").await;
    let room = h.room_row().await;
    assert_eq!(room.state, RoomState::Running);
    assert!(room.quiet, "nothing waits: the room is quiet");
}

// ---------------------------------------------------------------------------
// Slot waiters: no wake is lost (review of PR #240, P1-1 and P2-1)

fn one_slot() -> RoomSettings {
    RoomSettings {
        concurrent_turns: Some(1),
        ..RoomSettings::default()
    }
}

/// `a` runs; `b` and `c` wait for the one slot. Each has one pending
/// delivery.
async fn two_waiters(h: &Harness) {
    for name in ["a", "b", "c"] {
        h.human_post(&[name], &format!("task of {name}"))
            .await
            .unwrap();
    }
    assert!(h.claim("a", "a1").await.is_batch());
    assert_eq!(h.claim("b", "b1").await, held(HoldReason::RoomBusy, None));
    assert_eq!(h.claim("c", "c1").await, held(HoldReason::RoomBusy, None));
    h.link.take_wakes();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_waiter_that_another_member_passes_is_woken_at_the_next_free_slot() {
    let h = Harness::new(&["a", "b", "c"], one_slot()).await;
    two_waiters(&h).await;
    let (b, c) = (h.id("b").await, h.id("c").await);
    h.finish("a", "a1").await;
    let wakes = h.link.take_wakes();
    assert!(wakes.contains(&b) && wakes.contains(&c), "{wakes:?}");
    // `c` claims first and takes the slot; `b` waits again.
    assert!(h.claim("c", "c2").await.is_batch());
    assert_eq!(h.claim("b", "b2").await, held(HoldReason::RoomBusy, None));
    // The end of the turn of `c` wakes `b`, and `b` takes the slot.
    h.finish("c", "c2").await;
    assert_eq!(h.link.take_wakes(), std::slice::from_ref(&b));
    assert!(h.claim("b", "b3").await.is_batch());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_waiter_runs_when_a_woken_waiter_does_not_take_the_slot() {
    let settings = RoomSettings {
        turns_per_agent_per_hour: Some(1),
        ..one_slot()
    };
    let h = Harness::new(&["a", "b", "c"], settings).await;
    two_waiters(&h).await;
    // `b` gets a turn that its CLI started: it reaches its turn rate.
    h.write_turn_starts("b", 1).await;
    h.finish("a", "a1").await;
    let c = h.id("c").await;
    assert!(h.link.take_wakes().contains(&c));
    assert!(matches!(
        h.claim("b", "b2").await,
        Claim::Held(Hold {
            reason: HoldReason::TurnLimit,
            ..
        })
    ));
    // The slot is free, so `c` runs.
    assert!(h.claim("c", "c2").await.is_batch());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slot_waiter_gets_no_stale_wake_after_close_and_reopen() {
    let h = Harness::new(&["a", "b"], one_slot()).await;
    h.human_post(&["a"], "task of a").await.unwrap();
    h.human_post(&["b"], "task of b").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    assert_eq!(h.claim("b", "b1").await, held(HoldReason::RoomBusy, None));
    for action in [RoomAction::Close, RoomAction::Reopen] {
        h.hub
            .set_room_state(h.room.id.clone(), action)
            .await
            .unwrap();
    }
    h.link.take_wakes();
    // The old turn of `a` ends after the reopen. The close emptied the
    // queue of the room: nobody gets a wake from it.
    h.finish("a", "a1").await;
    assert_eq!(h.link.take_wakes(), Vec::<MemberId>::new());
}

// ---------------------------------------------------------------------------
// The budget and a crash (review of PR #240, P3-5)

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_that_runs_at_a_crash_counts_nothing_and_its_delivery_comes_again() {
    let mut h = Harness::new(&["a"], budget_of(1)).await;
    h.human_post(&["a"], "go").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    let report = h.restart().await;
    assert_eq!(report.reset_to_pending, 1, "{report:?}");
    assert_eq!(h.room_row().await.turns_used, 0);
    assert_eq!(h.turn("a", "a2").await, 1);
    assert_eq!(h.room_row().await.turns_used, 1);
}
