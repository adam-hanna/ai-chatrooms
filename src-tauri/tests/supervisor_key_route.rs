//! The release of the API-key route, `RouteChanged`, #311 and #307 with the
//! real core (issue #320; `docs/design-m4.md`, sections 6.3, 13.1 and 13.2;
//! PRD 5 (e), 8.6).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with `FakeProvider` agents, and drives it through the
//! functions behind the Tauri commands and `SupervisorHandle`. The fake
//! sends `SessionReady` with the route of `FakeControl::set_ready_route`; it
//! has no route check, so that route decides. No test runs a real CLI, and
//! no test sleeps: each wait is for an event or a row.
//!
//! The rows of the machine (each case of section 6.3) have their unit tests
//! in `supervisor/machine/session.rs` and `supervisor/machine/context.rs`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    compact_member_with, create_room_with, get_room_with, post_message_with, set_room_state_with,
    start_fresh_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeScript, FakeStart, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{CompactionCause, DriverEvent, DriverFactory, StopReason};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::model::{
    DeliveryState, MemberId, MemberState, MessageDraft, NewAgent, NewRoom, PermissionPreset,
    ProviderId, RoomAction, RoomEventKind, RoomId, RoomSettings, Route, SessionOrigin, TurnId,
    TurnState, TurnTrigger,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use common::{Sink, WAIT, eventually};
use tempfile::TempDir;

const PROVIDER: &str = "fake";

/// The name of the moderator of each room of this file.
const MODERATOR: &str = "moderator";

/// M5 (`docs/design-m5.md`, section 13.1): the moderator of each room of
/// this file. A create needs one. The fake moderator allows each gate item.
fn moderator() -> ai_chatrooms::model::NewModerator {
    ai_chatrooms::model::NewModerator {
        name: MODERATOR.to_owned(),
        settings: ai_chatrooms::model::ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(PROVIDER),
            model: None,
            effort: None,
            prompt: "Keep the agents on the brief.".to_owned(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}
const OTHER: &str = "other";

/// The first line of the Start fresh first turn (`templates/start_fresh.txt`).
const START_FRESH_TEXT: &str = "Your earlier session was lost.";

/// The handoff note of an earlier session (#311).
const OLD_NOTE: &str = "OLD-HANDOFF-NOTE-311";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    sink: Arc<Sink>,
    fake: FakeControl,
    provider: Arc<FakeProvider>,
    /// A second provider, for the release of another provider.
    other: FakeControl,
    other_provider: Arc<FakeProvider>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        let (other_provider, other) = FakeProvider::new(OTHER);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
            other,
            other_provider,
        }
    }

    async fn start(&self) -> Core {
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![
                self.provider.clone() as Arc<dyn DriverFactory>,
                self.other_provider.clone() as Arc<dyn DriverFactory>,
            ],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(
                BTreeMap::new(),
                &[ProviderId::from(PROVIDER), ProviderId::from(OTHER)],
            ),
        );
        let core = Core::start_with(config).await.unwrap();
        self.fake.hold_core_token(core.weak_token());
        self.other.hold_core_token(core.weak_token());
        core
    }

    async fn room(
        &self,
        core: &Core,
        agents: Vec<NewAgent>,
    ) -> (RoomId, HashMap<String, MemberId>) {
        let names: Vec<String> = agents.iter().map(|agent| agent.name.clone()).collect();
        let spec = NewRoom {
            full_auto: false,
            name: "key route".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents,
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: Some(moderator()),
        };
        let snapshot = create_room_with(core, spec).await.unwrap();
        let ids: HashMap<String, MemberId> = snapshot
            .members
            .iter()
            .map(|member| (member.name.clone(), member.id.clone()))
            .collect();
        let room = snapshot.room.id;
        for name in &names {
            wait_state(&self.sink, core, &room, name, MemberState::Idle).await;
        }
        (room, ids)
    }

    async fn shut_down(&self, core: &Core) {
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + std::time::Duration::from_secs(1),
            core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("no task of the core is left after the shutdown");
        for fake in [&self.fake, &self.other] {
            assert_eq!(fake.live_tasks(), 0);
            assert_eq!(fake.violations(), Vec::<String>::new());
        }
    }
}

fn agent_of(name: &str, provider: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider),
        model: None,
        effort: None,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::EditWorktree,
        context_policy: None,
        compact_threshold: None,
    }
}

fn agent(name: &str) -> NewAgent {
    agent_of(name, PROVIDER)
}

async fn state_of(core: &Core, room: &RoomId, name: &str) -> MemberState {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
        .state
}

async fn wait_state(sink: &Sink, core: &Core, room: &RoomId, name: &str, state: MemberState) {
    eventually(sink, &format!("{name} is {state:?}"), async || {
        state_of(core, room, name).await == state
    })
    .await;
}

async fn post(core: &Core, room: &RoomId, to: &str, body: &str) -> i64 {
    let draft = MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(core, room.clone(), draft)
        .await
        .unwrap()
        .seq
}

async fn wait_done(sink: &Sink, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
    eventually(
        sink,
        &format!("the delivery of #{seq} is done"),
        async || {
            core.store()
                .deliveries(room, seq)
                .await
                .unwrap()
                .into_iter()
                .any(|delivery| {
                    delivery.recipient == *member && delivery.state == DeliveryState::Done
                })
        },
    )
    .await;
}

fn prompts(fake: &FakeControl, member: &MemberId) -> Vec<String> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Prompt(text) => Some(text),
            _ => None,
        })
        .collect()
}

/// The routes of the `RouteChanged` events of `member`, in order.
fn route_changes(sink: &Sink, member: &MemberId) -> Vec<Route> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => match view.kind {
                RoomEventKind::RouteChanged {
                    member: about,
                    route,
                } if about == *member => Some(route),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn is_launch(call: &FakeCall) -> bool {
    matches!(call, FakeCall::Start | FakeCall::Resume(_))
}

async fn wait_launches(sink: &Sink, fake: &FakeControl, member: &MemberId, count: usize) {
    eventually(sink, &format!("{count} launches"), async || {
        fake.calls(member)
            .iter()
            .filter(|call| is_launch(call))
            .count()
            >= count
    })
    .await;
}

// ---------------------------------------------------------------------------
// The release of the API-key route (section 6.3)
// ---------------------------------------------------------------------------

/// After `release_key_route` returned, no turn starts on the driver of the
/// API key: the next prompt comes only after the shutdown of that driver
/// and a new launch. Each round posts a message at the same time as the
/// release, so a claim or a turn can be in flight (both orders).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_turn_starts_on_the_key_driver_after_the_release_returned() {
    let h = Harness::new();
    let core = h.start().await;
    h.fake.set_ready_route(Some(Route::ApiKey));
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    for round in 0..8 {
        // The driver is on the key: the first launch, or a restart.
        if round > 0 {
            h.fake.set_ready_route(Some(Route::ApiKey));
            let launches = h
                .fake
                .calls(&member)
                .iter()
                .filter(|c| is_launch(c))
                .count();
            assert!(h.fake.exit(&member, Some(1)));
            wait_launches(&h.sink, &h.fake, &member, launches + 1).await;
            wait_state(&h.sink, &core, &room, "worker", MemberState::Idle).await;
        }
        // The user turns the opt-in off: the next check gives the
        // subscription.
        h.fake.set_ready_route(Some(Route::Subscription));
        let before = h.fake.calls(&member).len();
        let release = async {
            core.supervisors()
                .release_key_route(ProviderId::from(PROVIDER))
                .await
                .unwrap();
            h.fake.calls(&member).len()
        };
        let body = format!("the task of round {round}");
        let post = post(&core, &room, "worker", &body);
        let (returned_at, seq) = if round % 2 == 0 {
            tokio::join!(release, post)
        } else {
            let (seq, returned_at) = tokio::join!(post, release);
            (returned_at, seq)
        };
        wait_done(&h.sink, &core, &room, seq, &member).await;
        // Review of PR #341, P1-1: when the turn of the message ran on the
        // old driver, the machine gives its `FinishInputs` before the
        // `DropDriver` of the same step. So wait for the shutdown of the
        // driver of the key and for the launch after it.
        eventually(
            &h.sink,
            &format!("round {round}: a shutdown and a new launch"),
            async || {
                let calls = h.fake.calls(&member);
                calls[before..]
                    .iter()
                    .position(|call| *call == FakeCall::Shutdown)
                    .is_some_and(|shutdown| calls[before + shutdown..].iter().any(is_launch))
            },
        )
        .await;
        let calls = h.fake.calls(&member);
        let shutdown = before
            + calls[before..]
                .iter()
                .position(|call| *call == FakeCall::Shutdown)
                .unwrap_or_else(|| panic!("round {round}: no shutdown in {:?}", &calls[before..]));
        let relaunch = shutdown
            + calls[shutdown..]
                .iter()
                .position(is_launch)
                .unwrap_or_else(|| {
                    panic!("round {round}: no new launch in {:?}", &calls[before..])
                });
        // Each prompt after the release returned comes after the new
        // launch. A turn that started before it ends on the old driver
        // (design-m4 6.3: it was already paid).
        for (index, call) in calls.iter().enumerate().skip(returned_at) {
            if matches!(call, FakeCall::Prompt(_)) {
                assert!(
                    index > relaunch,
                    "round {round}: a prompt after the release returned, on the driver of the key: {:?}",
                    &calls[before..]
                );
            }
        }
        // The message ran: on the old driver before the release returned,
        // or on the new driver.
        let ran = calls[before..]
            .iter()
            .position(|call| matches!(call, FakeCall::Prompt(text) if text.contains(&body)))
            .map(|index| before + index)
            .unwrap_or_else(|| {
                panic!(
                    "round {round}: the message did not run: {:?}",
                    &calls[before..]
                )
            });
        assert!(
            ran < returned_at || ran > relaunch,
            "round {round}: {:?}",
            &calls[before..]
        );
        wait_state(&h.sink, &core, &room, "worker", MemberState::Idle).await;
    }
    h.shut_down(&core).await;
}

/// `RouteChanged`: a new member on the subscription gives none; the first
/// `SessionReady` on the key gives one, and a later one on the
/// subscription another. An automatic restart on the same route gives none.
/// The release of one provider does not touch a member of another provider.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_changed_and_the_release_of_one_provider() {
    let h = Harness::new();
    let core = h.start().await;
    h.other.set_ready_route(Some(Route::ApiKey));
    let (room, ids) = h
        .room(&core, vec![agent("sub"), agent_of("keyed", OTHER)])
        .await;
    let (sub, keyed) = (ids["sub"].clone(), ids["keyed"].clone());

    // A new member on the subscription: no event. The member on the key:
    // one event.
    eventually(&h.sink, "the event of the key", async || {
        route_changes(&h.sink, &keyed) == vec![Route::ApiKey]
    })
    .await;
    assert_eq!(route_changes(&h.sink, &sub), Vec::<Route>::new());

    // An automatic restart on the same route: no second event.
    let launches = h
        .other
        .calls(&keyed)
        .iter()
        .filter(|c| is_launch(c))
        .count();
    assert!(h.other.exit(&keyed, Some(1)));
    wait_launches(&h.sink, &h.other, &keyed, launches + 1).await;
    wait_state(&h.sink, &core, &room, "keyed", MemberState::Idle).await;
    assert_eq!(route_changes(&h.sink, &keyed), vec![Route::ApiKey]);

    // The release of the first provider: the member of the other provider
    // keeps its driver of the key, and the member on the subscription
    // keeps its driver.
    let calls_sub = h.fake.calls(&sub).len();
    let calls_keyed = h.other.calls(&keyed).len();
    core.supervisors()
        .release_key_route(ProviderId::from(PROVIDER))
        .await
        .unwrap();
    assert_eq!(
        h.fake.calls(&sub).len(),
        calls_sub,
        "{:?}",
        h.fake.calls(&sub)
    );
    assert_eq!(h.other.calls(&keyed).len(), calls_keyed);

    // The release of the other provider, whose next check gives the
    // subscription: the driver goes, and the event of the new route comes.
    h.other.set_ready_route(Some(Route::Subscription));
    core.supervisors()
        .release_key_route(ProviderId::from(OTHER))
        .await
        .unwrap();
    let calls = h.other.calls(&keyed);
    assert!(
        calls[calls_keyed..].contains(&FakeCall::Shutdown),
        "{:?}",
        &calls[calls_keyed..]
    );
    eventually(&h.sink, "the event of the subscription", async || {
        route_changes(&h.sink, &keyed) == vec![Route::ApiKey, Route::Subscription]
    })
    .await;
    wait_state(&h.sink, &core, &room, "keyed", MemberState::Idle).await;
    let seq = post(&core, &room, "keyed", "after the release").await;
    wait_done(&h.sink, &core, &room, seq, &keyed).await;
    assert_eq!(route_changes(&h.sink, &sub), Vec::<Route>::new());
    h.shut_down(&core).await;
}

/// Review of PR #341, P1-2: a member on the key, and a stop of the core
/// during its first turn. The stored status has the route `ApiKey` during
/// that turn, so the next core gives no second "now uses your API key".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_of_the_core_during_the_first_turn_gives_no_second_route_changed() {
    let h = Harness::new();
    h.fake.set_ready_route(Some(Route::ApiKey));
    h.fake.script_for_text(
        &prompt_of("worker"),
        FakeScript {
            first_turn: FakeTurn::new(vec![FakeStep::Wait("hold".to_owned())]),
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let spec = NewRoom {
        full_auto: false,
        name: "key route".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![agent("worker")],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(moderator()),
    };
    let snapshot = create_room_with(&core, spec).await.unwrap();
    let room = snapshot.room.id;
    let member = snapshot
        .members
        .iter()
        .find(|row| row.name == "worker")
        .unwrap()
        .id
        .clone();
    eventually(&h.sink, "the first turn runs", async || {
        !prompts(&h.fake, &member).is_empty()
    })
    .await;
    eventually(&h.sink, "the event of the key", async || {
        route_changes(&h.sink, &member) == vec![Route::ApiKey]
    })
    .await;
    // The first turn did not end, and the stored route is the key.
    assert_eq!(
        state_of(&core, &room, "worker").await,
        MemberState::Starting
    );
    let stored = core.store().member(&member).await.unwrap().unwrap();
    assert_eq!(stored.status.route, Some(Route::ApiKey));
    h.shut_down(&core).await;

    // A new core: the session resumes on the key, with no event.
    h.fake.script(&member, FakeScript::default());
    let core = h.start().await;
    wait_launches(&h.sink, &h.fake, &member, 2).await;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Idle).await;
    let seq = post(&core, &room, "worker", "after the restart").await;
    wait_done(&h.sink, &core, &room, seq, &member).await;
    assert_eq!(route_changes(&h.sink, &member), vec![Route::ApiKey]);
    h.shut_down(&core).await;
}

/// Issue #347: a member on the key, a Close and a Reopen of its room. The
/// Reopen keeps the stored route, so the new actor gives no second "now
/// uses your API key".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_and_a_reopen_give_no_second_route_changed() {
    let h = Harness::new();
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    eventually(&h.sink, "the event of the key", async || {
        route_changes(&h.sink, &member) == vec![Route::ApiKey]
    })
    .await;

    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    wait_state(&h.sink, &core, &room, "worker", MemberState::Stopped).await;
    set_room_state_with(&core, room.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    wait_launches(&h.sink, &h.fake, &member, 2).await;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Idle).await;
    let seq = post(&core, &room, "worker", "after the reopen").await;
    wait_done(&h.sink, &core, &room, seq, &member).await;
    assert_eq!(route_changes(&h.sink, &member), vec![Route::ApiKey]);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// #311 (section 13.1)
// ---------------------------------------------------------------------------

/// A Start fresh with no open session row, then a stop of the core before
/// the first turn of the new session completed: the next start gets no old
/// handoff note, and runs the Start fresh first turn again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_fresh_with_no_open_row_never_brings_the_old_note_back() {
    let h = Harness::new();
    let core = h.start().await;
    let (_room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    // An earlier handoff: the open row ended with the note, and no new row
    // opened (for example `HandoffEnded(Ok)` in `error`).
    let supervisor = core.store().supervisor();
    let row = supervisor.open_session_of(&member).await.unwrap().unwrap();
    supervisor
        .end_session_with_note(&row.id, OLD_NOTE)
        .await
        .unwrap();
    h.shut_down(&core).await;

    // The next start is the `Handoff` start of that note, and it fails: the
    // member is in `error` with no open row. The first turn of the next
    // start waits, so that the core stops before it completes.
    h.fake.script(
        &member,
        FakeScript {
            starts: vec![FakeStart::LoginNeeded],
            first_turn: FakeTurn::new(vec![FakeStep::Wait("hold".to_owned())]),
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let room = core.store().member(&member).await.unwrap().unwrap().room_id;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Error).await;
    let supervisor = core.store().supervisor();
    assert_eq!(
        supervisor
            .start_facts(&member)
            .await
            .unwrap()
            .handoff_note
            .as_deref(),
        Some(OLD_NOTE)
    );
    start_fresh_with(&core, member.clone()).await.unwrap();
    eventually(&h.sink, "the row of the new session opened", async || {
        supervisor
            .start_facts(&member)
            .await
            .unwrap()
            .open_session
            .is_some_and(|open| open.origin == SessionOrigin::Restarted && !open.ready)
    })
    .await;
    assert_eq!(
        supervisor.start_facts(&member).await.unwrap().handoff_note,
        None
    );
    h.shut_down(&core).await;

    // A new core: the first turn of the session is `StartFresh` again, with
    // no old note.
    let core = h.start().await;
    eventually(
        &h.sink,
        "the Start fresh first turn runs again",
        async || {
            prompts(&h.fake, &member)
                .iter()
                .filter(|text| text.contains(START_FRESH_TEXT))
                .count()
                == 2
        },
    )
    .await;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Idle).await;
    let texts = prompts(&h.fake, &member);
    assert!(
        !texts.iter().any(|text| text.contains(OLD_NOTE)),
        "an old note reached the agent: {texts:?}"
    );
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// #307 (section 13.2)
// ---------------------------------------------------------------------------

/// A `TurnStarted` during a compaction step is a turn of the CLI: its row
/// begins with the trigger `cli`, the member stays busy until its end, and
/// the delivery that waits runs after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_of_the_cli_during_a_compaction_is_recorded() {
    let h = Harness::new();
    h.fake.script_for_text(
        &prompt_of("worker"),
        FakeScript {
            calls: vec![
                FakeStep::Event(DriverEvent::TurnStarted {
                    turn_id: TurnId::from("cli-1"),
                }),
                FakeStep::Compacted {
                    cause: CompactionCause::Requested,
                    before: Some(90),
                },
                FakeStep::CompactResult(Ok(())),
            ],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, vec![agent("worker")]).await;
    let member = ids["worker"].clone();
    compact_member_with(&core, member.clone(), None)
        .await
        .unwrap();
    let supervisor = core.store().supervisor();
    eventually(&h.sink, "the row of the turn of the CLI", async || {
        supervisor
            .turns_of(&member)
            .await
            .unwrap()
            .iter()
            .any(|turn| turn.id == TurnId::from("cli-1") && turn.trigger == TurnTrigger::Cli)
    })
    .await;
    wait_state(&h.sink, &core, &room, "worker", MemberState::Running).await;
    // A message waits for the end of that turn.
    let prompts_before = prompts(&h.fake, &member).len();
    let seq = post(&core, &room, "worker", "after the turn of the CLI").await;
    assert_eq!(prompts(&h.fake, &member).len(), prompts_before);
    assert!(
        h.fake
            .send_event(
                &member,
                DriverEvent::TurnCompleted {
                    turn_id: TurnId::from("cli-1"),
                    stop: StopReason::Completed,
                    inputs: Vec::new(),
                },
            )
            .await
    );
    wait_done(&h.sink, &core, &room, seq, &member).await;
    let turns = supervisor.turns_of(&member).await.unwrap();
    let cli = turns
        .iter()
        .find(|turn| turn.id == TurnId::from("cli-1"))
        .unwrap();
    assert_eq!(cli.state, TurnState::Completed);
    assert!(cli.input.is_empty());
    h.shut_down(&core).await;
}
