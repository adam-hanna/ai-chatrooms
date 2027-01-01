//! The steer of an urgent message with the real core (issue #324;
//! `docs/design-m4.md`, sections 7.4 to 7.7; PRD F4, 6.1, 7.4).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with `FakeProvider` agents, and drives it through the
//! functions behind the Tauri commands. The steer steps of the fake
//! (`FakeSteer`) give both kinds of driver: one that never holds a steer
//! (`Take`, `Cancel`) and one that holds it as the next turn (`Hold`). No
//! test runs a real CLI, and no test sleeps: each wait is for an event or a
//! row.
//!
//! The rows of the machine (each row of section 7.6) have their unit tests in
//! `supervisor/machine/steer.rs`.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    answer_approval_with, create_room_with, get_room_with, list_approvals_with, post_message_with,
    read_transcript_with, remove_member_with, restart_member_with, set_room_state_with,
    stop_turn_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeScript, FakeSteer, FakeSteerError, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{Capabilities, DriverFactory, ErrorKind, StopReason};
use ai_chatrooms::events::EventSink;
use ai_chatrooms::model::{
    ApprovalAnswer, Delivery, DeliveryState, MemberId, MemberState, MessageDraft, NewAgent,
    NewRoom, PermissionId, PermissionPreset, ProviderId, RoomAction, RoomId, RoomSettings, Route,
    TurnEventKind, TurnId,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::DATABASE_FILE;
use ai_chatrooms::supervisor::actor::{Limits, TokioClock};
use ai_chatrooms::supervisor::manager::SupervisorOptions;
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

/// The text of the steered input (`templates/steer_input.txt`).
const STEER_TEXT: &str = "urgent message for you";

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
}

impl Harness {
    fn new(script: FakeScript) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        fake.default_script(script);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
        }
    }

    async fn start(&self) -> Core {
        self.start_with_limits(Limits::default()).await
    }

    async fn start_with_limits(&self, limits: Limits) -> Core {
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            vec![self.provider.clone() as Arc<dyn DriverFactory>],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
        )
        .with_supervisor(SupervisorOptions::new(Arc::new(TokioClock::new()), limits));
        let core = Core::start_with(config).await.unwrap();
        self.fake.hold_core_token(core.weak_token());
        core
    }

    async fn room(&self, core: &Core) -> (RoomId, MemberId) {
        let spec = NewRoom {
            full_auto: false,
            name: "steer".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: vec![agent("impl")],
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
        wait_state(&self.sink, core, &room, MemberState::Idle).await;
        (room, ids["impl"].clone())
    }

    async fn shut_down(&self, core: &Core) {
        tokio::time::timeout(
            CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
            core.shutdown(),
        )
        .await
        .expect("the shutdown returns in its limit");
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("no task of the core is left after the shutdown");
        assert_eq!(self.fake.live_tasks(), 0);
        assert_eq!(self.fake.violations(), Vec::<String>::new());
    }

    fn steers(&self, member: &MemberId) -> Vec<String> {
        self.fake
            .calls(member)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::Steer(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn prompts(&self, member: &MemberId) -> Vec<String> {
        self.fake
            .calls(member)
            .into_iter()
            .filter_map(|call| match call {
                FakeCall::Prompt(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn launches(&self, member: &MemberId) -> usize {
        self.fake
            .calls(member)
            .iter()
            .filter(|call| matches!(call, FakeCall::Start | FakeCall::Resume(_)))
            .count()
    }

    /// Posts a task and waits until its turn runs (the gate `t1` of the
    /// script holds it) and its `turns` row exists. The member is `running`
    /// from the claim, before the row (`BeginTurn` after `TurnStarted`), so
    /// the test waits for the row too (review of PR #350, P1-1).
    async fn running_turn(&self, core: &Core, room: &RoomId, member: &MemberId) -> i64 {
        let prompts = self.prompts(member).len();
        let turns = counted_turns(core, member).await;
        let seq = post(core, room, "the task", false).await;
        eventually(&self.sink, "the prompt of the task", async || {
            self.prompts(member).len() > prompts
        })
        .await;
        wait_state(&self.sink, core, room, MemberState::Running).await;
        eventually(&self.sink, "the turns row of the task", async || {
            counted_turns(core, member).await > turns
        })
        .await;
        seq
    }

    /// Posts an urgent message and waits until the driver got its steer.
    async fn steered(&self, core: &Core, room: &RoomId, member: &MemberId, body: &str) -> i64 {
        let steers = self.steers(member).len();
        let seq = post(core, room, body, true).await;
        eventually(&self.sink, "the steer of the urgent message", async || {
            self.steers(member).len() > steers
        })
        .await;
        seq
    }
}

fn agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(PROVIDER),
        model: None,
        effort: None,
        prompt: format!("agent-prompt-of-{name}."),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::EditWorktree,
        context_policy: None,
        compact_threshold: None,
    }
}

/// A script whose first delivery turn waits for the gate `t1`, with the
/// steer steps `steers`.
fn script(steers: Vec<FakeSteer>) -> FakeScript {
    FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::Wait("t1".into())])],
        steers,
        ..FakeScript::default()
    }
}

fn hold(gate: Option<&str>) -> FakeSteer {
    FakeSteer::Hold {
        gate: gate.map(str::to_owned),
        steps: vec![FakeStep::Text("the held turn".into())],
    }
}

async fn state_of(core: &Core, room: &RoomId) -> MemberState {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == "impl")
        .expect("the member impl")
        .state
}

async fn wait_state(sink: &Sink, core: &Core, room: &RoomId, state: MemberState) {
    eventually(sink, &format!("impl is {state:?}"), async || {
        state_of(core, room).await == state
    })
    .await;
}

async fn post(core: &Core, room: &RoomId, body: &str, urgent: bool) -> i64 {
    let draft = MessageDraft {
        to: vec!["impl".to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent,
    };
    post_message_with(core, room.clone(), draft)
        .await
        .unwrap()
        .seq
}

async fn delivery(core: &Core, room: &RoomId, seq: i64, member: &MemberId) -> Delivery {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .expect("the delivery")
}

async fn wait_delivery(
    sink: &Sink,
    core: &Core,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
    state: DeliveryState,
) -> Delivery {
    eventually(
        sink,
        &format!("the delivery of #{seq} is {state:?}"),
        async || delivery(core, room, seq, member).await.state == state,
    )
    .await;
    delivery(core, room, seq, member).await
}

/// The count of counted turns of the member (the turn rate of PRD 7.5).
async fn counted_turns(core: &Core, member: &MemberId) -> usize {
    core.store().turn_starts(member, 0).await.unwrap().len()
}

// ---------------------------------------------------------------------------
// A driver that never holds a steer
// ---------------------------------------------------------------------------

/// Rows 1, 7, 10 and 14 (sections 7.4 and 7.7): the running turn takes the
/// urgent message. Both deliveries end `done` in the one finish of the turn,
/// with no attempt, and the turn counts one time. The transcript has the
/// `steered` row with the stored text.
#[tokio::test]
async fn a_steer_into_a_running_turn_ends_both_deliveries_in_one_counted_turn() {
    let h = Harness::new(script(Vec::new()));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let counted = counted_turns(&core, &member).await;
    let urgent = h
        .steered(&core, &room, &member, "Stop and look at URGENT-1.")
        .await;
    let steer = &h.steers(&member)[0];
    assert!(steer.contains(STEER_TEXT), "{steer}");
    assert!(steer.contains("Stop and look at URGENT-1."), "{steer}");
    h.fake.release("t1");
    let first = wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(first.turn_id, second.turn_id);
    assert_eq!((first.attempts, second.attempts), (0, 0));
    assert_eq!(counted_turns(&core, &member).await, counted);
    assert_eq!(h.prompts(&member).len(), 2, "the first turn and the task");
    wait_state(&h.sink, &core, &room, MemberState::Idle).await;
    // The `steered` row of section 7.7, with no marker.
    let turns = read_transcript_with(&core, member.clone(), None, None, None)
        .await
        .unwrap();
    let turn = turns
        .iter()
        .find(|turn| Some(&turn.id) == first.turn_id.as_ref())
        .expect("the turn");
    let steered: Vec<_> = turn
        .events
        .iter()
        .filter(|event| event.kind == TurnEventKind::Steered)
        .collect();
    assert_eq!(steered.len(), 1, "{:?}", turn.events);
    assert!(
        steered[0].payload.contains("URGENT-1"),
        "{}",
        steered[0].payload
    );
    assert!(
        steered[0].payload.contains("inputId"),
        "{}",
        steered[0].payload
    );
    let marker = steer
        .split("[marker ")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .expect("a marker");
    assert!(
        !steered[0].payload.contains(marker),
        "{}",
        steered[0].payload
    );
    h.shut_down(&core).await;
}

/// Row 17 with a driver that cancels the steer, and row 11 with a driver
/// that refuses it: the urgent delivery goes back to `pending` with no
/// attempt, and the next turn takes it as a normal delivery.
#[tokio::test]
async fn a_cancelled_or_refused_steer_runs_in_the_next_turn_with_no_attempt() {
    for steer in [
        FakeSteer::Cancel,
        FakeSteer::Fail(FakeSteerError::NotSteerable),
        FakeSteer::Fail(FakeSteerError::Protocol),
    ] {
        let h = Harness::new(script(vec![steer.clone()]));
        let core = h.start().await;
        let (room, member) = h.room(&core).await;
        let task = h.running_turn(&core, &room, &member).await;
        let urgent = h.steered(&core, &room, &member, "URGENT-2").await;
        let pending = wait_delivery(
            &h.sink,
            &core,
            &room,
            urgent,
            &member,
            DeliveryState::Pending,
        )
        .await;
        assert_eq!(pending.attempts, 0, "{steer:?}");
        h.fake.release("t1");
        wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
        let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
        assert_eq!(done.attempts, 0, "{steer:?}");
        let prompts = h.prompts(&member);
        assert_eq!(prompts.len(), 3, "{steer:?}: {prompts:?}");
        assert!(prompts[2].contains("URGENT-2"), "{steer:?}");
        h.shut_down(&core).await;
    }
}

/// Row 18 with a started steer: Stop turn ends the turn, and both
/// deliveries end `done` (design-m3 10.2).
#[tokio::test]
async fn stop_turn_with_a_started_steer_ends_both_deliveries_done() {
    let h = Harness::new(script(Vec::new()));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-3").await;
    stop_turn_with(&core, member.clone()).await.unwrap();
    let first = wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(first.turn_id, second.turn_id);
    assert_eq!(h.prompts(&member).len(), 2);
    wait_state(&h.sink, &core, &room, MemberState::Idle).await;
    h.shut_down(&core).await;
}

/// Rows 13 and 19: the process exits with a steered input. The turn input
/// counts an attempt (its turn began); the steered input goes back with no
/// attempt. Both run again on the new process.
#[tokio::test]
async fn an_exit_with_a_steered_input_returns_it_with_no_attempt() {
    let h = Harness::new(script(Vec::new()));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-4").await;
    let launches = h.launches(&member);
    assert!(h.fake.exit(&member, Some(1)));
    let first = wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!((first.attempts, second.attempts), (1, 0));
    assert!(h.launches(&member) > launches);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// A driver that holds a steer as the next turn
// ---------------------------------------------------------------------------

/// Rows 15 and 16: the CLI holds the steer, ends the turn, and runs the held
/// input as its next turn. The member makes no prompt for it, and the turn
/// row has the stored text of the steer.
#[tokio::test]
async fn a_held_steer_runs_as_the_next_turn_with_its_text() {
    let h = Harness::new(script(vec![hold(None)]));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let counted = counted_turns(&core, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-5").await;
    h.fake.release("t1");
    let first = wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_ne!(first.turn_id, second.turn_id);
    assert_eq!((first.attempts, second.attempts), (0, 0));
    assert_eq!(h.prompts(&member).len(), 2, "no prompt for the held turn");
    assert_eq!(counted_turns(&core, &member).await, counted + 1);
    wait_state(&h.sink, &core, &room, MemberState::Idle).await;
    let turns = read_transcript_with(&core, member.clone(), None, None, None)
        .await
        .unwrap();
    let held = turns
        .iter()
        .find(|turn| Some(&turn.id) == second.turn_id.as_ref())
        .expect("the held turn");
    assert!(held.input.contains("URGENT-5"), "{}", held.input);
    assert!(held.input.contains(STEER_TEXT), "{}", held.input);
    // Section 7.7: the held input shows one time, as the input of its own
    // turn, with no `steered` row in either turn.
    for turn in &turns {
        assert!(
            !turn
                .events
                .iter()
                .any(|event| event.kind == TurnEventKind::Steered),
            "{:?}",
            turn.events
        );
    }
    h.shut_down(&core).await;
}

/// Row 20 and decision 8: a held steer runs as one turn also when the room
/// was paused while the steered turn ran. After it, the member claims as
/// normal, and the hub holds it.
#[tokio::test]
async fn a_held_steer_runs_also_when_the_room_was_paused_during_the_turn() {
    let h = Harness::new(script(vec![hold(None)]));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-6").await;
    set_room_state_with(&core, room.clone(), RoomAction::Pause)
        .await
        .unwrap();
    let later = post(&core, &room, "a task after the pause", false).await;
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    wait_state(&h.sink, &core, &room, MemberState::Held).await;
    assert_eq!(
        delivery(&core, &room, later, &member).await.state,
        DeliveryState::Pending
    );
    set_room_state_with(&core, room.clone(), RoomAction::Resume)
        .await
        .unwrap();
    wait_delivery(&h.sink, &core, &room, later, &member, DeliveryState::Done).await;
    h.shut_down(&core).await;
}

/// Rows 18 and 17: Stop turn cancels a held steer that did not start. The
/// delivery goes back to `pending` with no attempt, and the next turn of the
/// member takes it as a normal delivery.
#[tokio::test]
async fn stop_turn_cancels_a_held_steer() {
    let h = Harness::new(script(vec![hold(Some("never"))]));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-7").await;
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    // The steer is held: the member stays `running` with no prompt.
    assert_eq!(state_of(&core, &room).await, MemberState::Running);
    assert_eq!(h.prompts(&member).len(), 2);
    stop_turn_with(&core, member.clone()).await.unwrap();
    let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(done.attempts, 0);
    let prompts = h.prompts(&member);
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[2].contains("URGENT-7"));
    wait_state(&h.sink, &core, &room, MemberState::Idle).await;
    h.shut_down(&core).await;
}

/// Row 19: the removal of the member with a held steer. Its deliveries go
/// `failed` with no attempt (`docs/design-m2.md`, section 5.7).
#[tokio::test]
async fn the_removal_with_a_held_steer_fails_its_delivery_with_no_attempt() {
    let h = Harness::new(script(vec![hold(Some("never"))]));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-8").await;
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    remove_member_with(&core, member.clone()).await.unwrap();
    let failed = wait_delivery(
        &h.sink,
        &core,
        &room,
        urgent,
        &member,
        DeliveryState::Failed,
    )
    .await;
    assert_eq!(failed.attempts, 0);
    h.shut_down(&core).await;
}

/// Rows 21 and 22 with a driver that cannot interrupt: the held steer does
/// not start in two time limits, so it goes back to `pending` with no
/// attempt, and a new process takes the session and runs it.
#[tokio::test]
async fn a_held_steer_that_never_starts_ends_with_a_new_process() {
    let h = Harness::new(script(vec![hold(Some("never"))]));
    h.fake.set_capabilities(Capabilities {
        interrupt: false,
        ..h.provider.capabilities()
    });
    let limits = Limits {
        start: Duration::from_secs(1),
        ..Limits::default()
    };
    let core = h.start_with_limits(limits).await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-9").await;
    let launches = h.launches(&member);
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(done.attempts, 0);
    assert_eq!(h.launches(&member), launches + 1);
    assert!(h.prompts(&member).last().unwrap().contains("URGENT-9"));
    h.shut_down(&core).await;
}

/// Row 21 with a driver that can interrupt: the interrupt cancels the held
/// steer (row 17), and the next turn takes it with no new process.
#[tokio::test]
async fn a_held_steer_that_never_starts_is_interrupted() {
    let h = Harness::new(script(vec![hold(Some("never"))]));
    let limits = Limits {
        start: Duration::from_secs(1),
        ..Limits::default()
    };
    let core = h.start_with_limits(limits).await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-10").await;
    let launches = h.launches(&member);
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(done.attempts, 0);
    assert_eq!(h.launches(&member), launches);
    h.shut_down(&core).await;
}

/// Row 15a (section 6.3): with `release_owed`, the held input never runs on
/// the process of the API key. It goes back to `pending` with no attempt,
/// and the new process runs it. An `Urgent` after the release gives no
/// steer (row 4).
#[tokio::test]
async fn a_held_steer_with_release_owed_runs_on_the_new_process() {
    let h = Harness::new(script(vec![hold(None)]));
    h.fake.set_ready_route(Some(Route::ApiKey));
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, "URGENT-11").await;
    h.fake.set_ready_route(Some(Route::Subscription));
    core.supervisors()
        .release_key_route(ProviderId::from(PROVIDER))
        .await
        .unwrap();
    let steers = h.steers(&member).len();
    let after = post(&core, &room, "URGENT-12", true).await;
    let launches = h.launches(&member);
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let first = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, after, &member, DeliveryState::Done).await;
    assert_eq!((first.attempts, second.attempts), (0, 0));
    assert_eq!(
        h.steers(&member).len(),
        steers,
        "no steer after the release"
    );
    assert!(h.launches(&member) > launches);
    let prompts = h.prompts(&member);
    assert!(prompts.last().unwrap().contains("URGENT-11"), "{prompts:?}");
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// A late held turn (rows 21 and 16; issue #352)
// ---------------------------------------------------------------------------

/// The time limit of a held steer in the late-turn tests. The test releases
/// the held turn right after the interrupt of row 21, well before row 22.
const LATE_LIMIT: Duration = Duration::from_secs(2);

/// A core whose driver holds the steer past the interrupt
/// (`FakeSteer::HoldPastInterrupt`): the held turn waits for the gate
/// `late`, then runs `steps`. Returns when the task turn ended and the
/// machine sent the interrupt of row 21.
struct Late {
    h: Harness,
    core: Core,
    room: RoomId,
    member: MemberId,
    urgent: i64,
    /// The count of counted turns after the task turn.
    counted: usize,
}

async fn late_hold(steps: Vec<FakeStep>, body: &str) -> Late {
    let h = Harness::new(script(vec![FakeSteer::HoldPastInterrupt {
        gate: Some("late".to_owned()),
        steps,
    }]));
    let core = h
        .start_with_limits(Limits {
            start: LATE_LIMIT,
            ..Limits::default()
        })
        .await;
    let (room, member) = h.room(&core).await;
    let task = h.running_turn(&core, &room, &member).await;
    let urgent = h.steered(&core, &room, &member, body).await;
    h.fake.release("t1");
    wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let counted = counted_turns(&core, &member).await;
    // Row 21: the held turn did not start in its limit.
    eventually(&h.sink, "the interrupt of row 21", async || {
        interrupts(&h.fake, &member) == 1
    })
    .await;
    assert_eq!(
        delivery(&core, &room, urgent, &member).await.state,
        DeliveryState::InTurn
    );
    Late {
        h,
        core,
        room,
        member,
        urgent,
        counted,
    }
}

fn interrupts(fake: &FakeControl, member: &MemberId) -> usize {
    fake.calls(member)
        .iter()
        .filter(|call| matches!(call, FakeCall::Interrupt))
        .count()
}

/// `turns.counted` of the turn `turn`, read from the database.
async fn turn_counted(data: &Path, turn: &TurnId) -> bool {
    use sqlx::{ConnectOptions, Connection};
    let mut db = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .read_only(true)
        .connect()
        .await
        .unwrap();
    let counted: bool = sqlx::query_scalar("SELECT counted FROM turns WHERE id = ?")
        .bind(turn.as_str())
        .fetch_one(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    counted
}

/// The ID of the late held turn: the turn whose input is the steered text.
async fn late_turn_id(core: &Core, member: &MemberId) -> TurnId {
    read_transcript_with(core, member.clone(), None, None, None)
        .await
        .unwrap()
        .into_iter()
        .find(|turn| turn.input.contains(STEER_TEXT))
        .expect("the late held turn")
        .id
}

/// Rows 21 and 16: the held turn starts after the interrupt of the machine
/// and completes. Its delivery is `done` with no attempt, and the turn
/// counts (`turns.counted = 1`).
#[tokio::test]
async fn a_late_held_turn_that_completes_is_done_and_counts() {
    let l = late_hold(vec![FakeStep::Text("late".into())], "URGENT-20").await;
    l.h.fake.release("late");
    let done = wait_delivery(
        &l.h.sink,
        &l.core,
        &l.room,
        l.urgent,
        &l.member,
        DeliveryState::Done,
    )
    .await;
    assert_eq!(done.attempts, 0);
    let late = late_turn_id(&l.core, &l.member).await;
    assert_eq!(done.turn_id.as_ref(), Some(&late));
    assert!(turn_counted(&l.h.data, &late).await);
    assert_eq!(counted_turns(&l.core, &l.member).await, l.counted + 1);
    assert_eq!(
        l.h.prompts(&l.member).len(),
        2,
        "no prompt for the late turn"
    );
    wait_state(&l.h.sink, &l.core, &l.room, MemberState::Idle).await;
    l.h.shut_down(&l.core).await;
}

/// Rows 21 and 16: the late held turn ends `Interrupted` (the late effect of
/// the interrupt of the machine). Its input goes back to `pending` with no
/// attempt, the turn does not count (`turns.counted = 0`), and the next
/// normal turn takes the urgent message.
#[tokio::test]
async fn a_late_held_turn_that_the_interrupt_ends_returns_its_input_and_does_not_count() {
    let l = late_hold(vec![FakeStep::End(StopReason::Interrupted)], "URGENT-21").await;
    l.h.fake.release("late");
    let done = wait_delivery(
        &l.h.sink,
        &l.core,
        &l.room,
        l.urgent,
        &l.member,
        DeliveryState::Done,
    )
    .await;
    assert_eq!(done.attempts, 0);
    let late = late_turn_id(&l.core, &l.member).await;
    assert_ne!(done.turn_id.as_ref(), Some(&late));
    assert!(!turn_counted(&l.h.data, &late).await);
    // Only the normal turn that took the returned message counts.
    assert_eq!(counted_turns(&l.core, &l.member).await, l.counted + 1);
    let prompts = l.h.prompts(&l.member);
    assert_eq!(prompts.len(), 3, "{prompts:?}");
    assert!(prompts[2].contains("URGENT-21"));
    l.h.shut_down(&l.core).await;
}

/// Issue #352, item 2: the M2 rate-limit rule holds for a late held turn.
/// Its input goes back to `pending` with no attempt, the turn does not
/// count, and the member is `held` until the reset time, with no claim.
#[tokio::test]
async fn a_rate_limited_late_held_turn_holds_the_member() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let resets_at = i64::try_from(now).unwrap() + 3_600_000;
    let l = late_hold(
        vec![
            FakeStep::Error {
                message: "You hit your usage limit.".to_owned(),
                kind: ErrorKind::RateLimited {
                    resets_at: Some(resets_at),
                },
                recoverable: false,
            },
            FakeStep::End(StopReason::Failed),
        ],
        "URGENT-22",
    )
    .await;
    l.h.fake.release("late");
    wait_state(&l.h.sink, &l.core, &l.room, MemberState::Held).await;
    let pending = delivery(&l.core, &l.room, l.urgent, &l.member).await;
    assert_eq!(pending.state, DeliveryState::Pending);
    assert_eq!(pending.attempts, 0);
    let late = late_turn_id(&l.core, &l.member).await;
    assert!(!turn_counted(&l.h.data, &late).await);
    assert_eq!(counted_turns(&l.core, &l.member).await, l.counted);
    assert_eq!(l.h.prompts(&l.member).len(), 2, "no turn against the limit");
    l.h.shut_down(&l.core).await;
}

/// Issue #352, item 1: Stop turn of the human after the interrupt of row
/// 21, while the steer is still held. The held turn starts late; the stop
/// of the human wins: the machine interrupts the turn, and the Stop turn
/// rules make its delivery `done` in that turn (design-m3 10.2), with no
/// further prompt.
#[tokio::test]
async fn stop_turn_after_the_interrupt_of_the_machine_stops_the_late_held_turn() {
    let l = late_hold(vec![FakeStep::Wait("never".into())], "URGENT-23").await;
    stop_turn_with(&l.core, l.member.clone()).await.unwrap();
    eventually(&l.h.sink, "the interrupt of Stop turn", async || {
        interrupts(&l.h.fake, &l.member) == 2
    })
    .await;
    l.h.fake.release("late");
    let done = wait_delivery(
        &l.h.sink,
        &l.core,
        &l.room,
        l.urgent,
        &l.member,
        DeliveryState::Done,
    )
    .await;
    assert_eq!(done.attempts, 0);
    let late = late_turn_id(&l.core, &l.member).await;
    assert_eq!(done.turn_id.as_ref(), Some(&late));
    // The machine interrupted the late turn: three interrupts in all.
    assert_eq!(interrupts(&l.h.fake, &l.member), 3);
    assert_eq!(l.h.prompts(&l.member).len(), 2);
    wait_state(&l.h.sink, &l.core, &l.room, MemberState::Idle).await;
    l.h.shut_down(&l.core).await;
}

// ---------------------------------------------------------------------------
// No steer
// ---------------------------------------------------------------------------

/// Row 3: no steer into a turn that the CLI started by itself. At its end
/// the member claims as from `idle`, and that claim takes the urgent
/// delivery.
#[tokio::test]
async fn no_steer_into_a_turn_of_the_cli() {
    let h = Harness::new(FakeScript::default());
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    assert!(
        h.fake
            .cli_turn(&member, FakeTurn::new(vec![FakeStep::Wait("c1".into())]))
            .await
    );
    wait_state(&h.sink, &core, &room, MemberState::Running).await;
    let urgent = post(&core, &room, "URGENT-13", true).await;
    h.fake.release("c1");
    wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert!(h.steers(&member).is_empty());
    assert!(h.prompts(&member).last().unwrap().contains("URGENT-13"));
    h.shut_down(&core).await;
}

/// Row 4: no steer during a step (here the handoff turn of a restart, state
/// `compacting`). The claim at the end of the step takes the urgent
/// delivery as a normal turn.
#[tokio::test]
async fn an_urgent_message_during_a_step_waits_for_its_end() {
    let h = Harness::new(FakeScript {
        turns: vec![FakeTurn::new(vec![
            FakeStep::Wait("handoff".into()),
            FakeStep::Text("the note".into()),
        ])],
        ..FakeScript::default()
    });
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    restart_member_with(&core, member.clone()).await.unwrap();
    wait_state(&h.sink, &core, &room, MemberState::Compacting).await;
    let urgent = post(&core, &room, "URGENT-16", true).await;
    assert_eq!(
        delivery(&core, &room, urgent, &member).await.state,
        DeliveryState::Pending
    );
    h.fake.release("handoff");
    let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(done.attempts, 0);
    assert!(h.steers(&member).is_empty());
    assert!(h.prompts(&member).last().unwrap().contains("URGENT-16"));
    h.shut_down(&core).await;
}

/// Row 4: no steer while a permission request is open. When the human
/// answers it, the member steers.
#[tokio::test]
async fn an_urgent_message_waits_for_an_open_request() {
    let h = Harness::new(FakeScript {
        turns: vec![FakeTurn::new(vec![
            FakeStep::PermissionRequest {
                id: PermissionId::from("p1"),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": "make" }),
                key: "Bash(make)".to_owned(),
                note: None,
                shell: None,
            },
            FakeStep::Wait("t1".into()),
        ])],
        ..FakeScript::default()
    });
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let task = post(&core, &room, "the task", false).await;
    wait_state(&h.sink, &core, &room, MemberState::NeedsApproval).await;
    let urgent = post(&core, &room, "URGENT-14", true).await;
    let mut approvals = Vec::new();
    eventually(&h.sink, "the row of the request", async || {
        approvals = list_approvals_with(&core).await.unwrap();
        !approvals.is_empty()
    })
    .await;
    assert!(h.steers(&member).is_empty());
    answer_approval_with(&core, approvals[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    eventually(&h.sink, "the steer after the answer", async || {
        !h.steers(&member).is_empty()
    })
    .await;
    h.fake.release("t1");
    let first = wait_delivery(&h.sink, &core, &room, task, &member, DeliveryState::Done).await;
    let second = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(first.turn_id, second.turn_id);
    h.shut_down(&core).await;
}

/// Row 5: an urgent message to an idle member starts a normal turn (as a
/// `Wake`), with no steer. The hub refuses an urgent message in a paused
/// room (section 7.4), so a paused room gives no `Urgent`.
#[tokio::test]
async fn an_urgent_message_to_an_idle_member_starts_a_normal_turn() {
    let h = Harness::new(FakeScript::default());
    let core = h.start().await;
    let (room, member) = h.room(&core).await;
    let urgent = post(&core, &room, "URGENT-15", true).await;
    let done = wait_delivery(&h.sink, &core, &room, urgent, &member, DeliveryState::Done).await;
    assert_eq!(done.attempts, 0);
    assert!(h.steers(&member).is_empty());
    assert!(h.prompts(&member).last().unwrap().contains("URGENT-15"));
    h.shut_down(&core).await;
}
