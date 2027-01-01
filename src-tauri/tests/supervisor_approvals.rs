//! Approvals and Stop turn with the real core (issue #278;
//! `docs/design-m3.md`, sections 7 and 10.2; PRD 4 F4, F6, 11.7).
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory, with `FakeProvider` agents, and drives it only through the
//! functions behind the Tauri commands. It reads the events of a sink, the
//! calls of the fakes and the rows of the store. No test runs a real CLI,
//! and no test sleeps: each wait is for an event or a row, and the gates of
//! `FakeControl` hold a turn.
//!
//! The rows of the machine (sections 7.3 and 10.2) have their unit tests in
//! `supervisor/machine/approval.rs` and `supervisor/machine/control.rs`:
//! also the handoff request turn, a second Stop turn and a failed interrupt,
//! which need a step that the fake cannot make here.

mod common;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    answer_approval_with, create_room_with, get_room_with, list_approval_rules_with,
    list_approvals_with, post_message_with, revoke_approval_rule_with, set_room_state_with,
    stop_turn_with,
};
use ai_chatrooms::drivers::fake::{
    FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{
    Decision, DriverEvent, DriverFactory, PermissionRequest, ShellRequest,
};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{DataChanged, DataPart, EventSink, UiEvent};
use ai_chatrooms::model::{
    ApprovalAnswer, ApprovalId, ApprovalState, ApprovalView, DeliveryState, MemberId, MemberState,
    MessageDraft, NewAgent, NewRoom, PermissionId, PermissionPreset, ProviderId, RoomAction,
    RoomId, RoomSettings, RuleKind, TurnEventKind,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::DATABASE_FILE;
use ai_chatrooms::supervisor::SupervisorError;
use common::{Sink, WAIT, eventually};
use serde_json::json;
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
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        Self {
            _dir: dir,
            data,
            repo,
            sink: Arc::new(Sink::default()),
            fake,
            provider,
        }
    }

    /// A new core on the same data directory, with a new fake and sink (a
    /// restart of the app).
    fn restarted(&self) -> (Arc<Sink>, FakeControl, Arc<FakeProvider>) {
        let (provider, fake) = FakeProvider::new(PROVIDER);
        (Arc::new(Sink::default()), fake, provider)
    }

    async fn start(&self) -> Core {
        start_core(&self.data, &self.sink, &self.fake, &self.provider).await
    }

    /// Runs `statement` on a second connection to the database of the test
    /// (#577: a fault, or a row that ends behind the actor).
    async fn sql(&self, statement: &str) {
        use sqlx::sqlite::SqliteConnectOptions;
        let options = SqliteConnectOptions::new()
            .filename(self.data.join(DATABASE_FILE))
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }

    /// Gives the agent `name` these delivery turns.
    fn script(&self, name: &str, turns: Vec<FakeTurn>) {
        self.fake.script_for_text(
            &prompt_of(name),
            FakeScript {
                turns,
                ..FakeScript::default()
            },
        );
    }

    async fn room(&self, core: &Core, names: &[&str]) -> (RoomId, HashMap<String, MemberId>) {
        let agents = names
            .iter()
            .map(|name| NewAgent {
                about: String::new(),
                name: (*name).to_owned(),
                role: format!("the {name}"),
                provider: ProviderId::from(PROVIDER),
                model: None,
                effort: None,
                prompt: prompt_of(name),
                is_moderator: false,
                worktree: false,
                permission_preset: PermissionPreset::EditWorktree,
                context_policy: None,
                compact_threshold: None,
            })
            .collect();
        let spec = NewRoom {
            full_auto: false,
            name: "approvals".to_owned(),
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
        for name in names {
            wait_state(&self.sink, core, &room, name, MemberState::Idle).await;
        }
        (room, ids)
    }

    async fn shut_down(&self, core: &Core) {
        shut_down(core, &self.fake).await;
    }
}

async fn start_core(
    data: &std::path::Path,
    sink: &Arc<Sink>,
    fake: &FakeControl,
    provider: &Arc<FakeProvider>,
) -> Core {
    let config = CoreConfig::new(
        "test",
        "0",
        data,
        vec![provider.clone() as Arc<dyn DriverFactory>],
        sink.clone() as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
    );
    let core = Core::start_with(config).await.unwrap();
    fake.hold_core_token(core.weak_token());
    core
}

/// Shuts the core down in its limit, and checks that the fake left no task
/// and saw no break of the driver contract.
async fn shut_down(core: &Core, fake: &FakeControl) {
    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + std::time::Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("the shutdown returns in its limit");
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert_eq!(fake.live_tasks(), 0);
    assert_eq!(fake.violations(), Vec::<String>::new());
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

async fn delivery(
    core: &Core,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
) -> Option<DeliveryState> {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .map(|delivery| delivery.state)
}

async fn wait_done(sink: &Sink, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
    eventually(
        sink,
        &format!("the delivery of #{seq} is done"),
        async || delivery(core, room, seq, member).await == Some(DeliveryState::Done),
    )
    .await;
}

/// Waits until the tray holds `count` open requests, and returns them.
async fn wait_open(sink: &Sink, core: &Core, count: usize) -> Vec<ApprovalView> {
    eventually(sink, &format!("{count} open requests"), async || {
        list_approvals_with(core).await.unwrap().len() == count
    })
    .await;
    list_approvals_with(core).await.unwrap()
}

/// The view of the request `permission`: the row has the ID of the driver.
async fn row_of(core: &Core, permission: &str) -> ApprovalId {
    let rows = core.store().open_approvals().await.unwrap();
    rows.into_iter()
        .find(|row| row.permission_id == PermissionId::from(permission))
        .unwrap_or_else(|| panic!("no open row for {permission}"))
        .id
}

/// The states of a row in the `approval://changed` events, in order.
fn changes(sink: &Sink, approval: &ApprovalId) -> Vec<ApprovalState> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::ApprovalChanged(view) if view.id == *approval => Some(view.state),
            _ => None,
        })
        .collect()
}

/// The states of a member in its `MemberChanged` events, with each repeat
/// removed.
fn states(sink: &Sink, member: &MemberId) -> Vec<MemberState> {
    let mut states: Vec<MemberState> = Vec::new();
    for event in sink.events() {
        if let UiEvent::MemberChanged(view) = event
            && view.id == *member
            && states.last() != Some(&view.state)
        {
            states.push(view.state);
        }
    }
    states
}

/// The `(decision, by)` of each `permission` row of the transcript of the
/// member, oldest first.
async fn permission_rows(core: &Core, member: &MemberId) -> Vec<(String, String)> {
    let turns = core.store().transcript(member, None, 50).await.unwrap();
    turns
        .into_iter()
        .flat_map(|(_, events)| events)
        .filter(|event| event.kind == TurnEventKind::Permission)
        .map(|event| {
            (
                event.payload["decision"].as_str().unwrap().to_owned(),
                event.payload["by"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn answers(fake: &FakeControl, member: &MemberId) -> Vec<(PermissionId, Decision)> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::AnswerPermission(id, decision) => Some((id, decision)),
            _ => None,
        })
        .collect()
}

fn request(id: &str, command: &str) -> PermissionRequest {
    PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".to_owned(),
        input: json!({ "command": command }),
        key: json!({ "command": command, "tool": "Bash" }).to_string(),
        note: None,
        shell: Some(ShellRequest {
            line: Some(command.to_owned()),
            unsandboxed: false,
        }),
    }
}

/// A request that the turn waits for.
fn ask(id: &str, command: &str) -> FakeStep {
    let PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    } = request(id, command);
    FakeStep::PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    }
}

/// A request that the turn does not wait for.
fn ask_and_go_on(id: &str, command: &str) -> FakeStep {
    FakeStep::Event(DriverEvent::PermissionRequest(Box::new(request(
        id, command,
    ))))
}

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

// ---------------------------------------------------------------------------
// Section 7.3
// ---------------------------------------------------------------------------

/// A request blocks only its own member: a second member completes a turn
/// during the wait. Allow once answers the driver, the row is `allowed`, and
/// the transcript has a row for the request and for the answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_blocks_only_its_own_member() {
    let h = Harness::new();
    h.script(
        "a",
        vec![turn(vec![ask("p1", "ls"), FakeStep::Text("done".into())])],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a", "b"]).await;
    let (a, b) = (&ids["a"], &ids["b"]);

    let task = post(&core, &room, "a", "List the files.").await;
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    let open = wait_open(&h.sink, &core, 1).await;
    assert_eq!(open[0].member_id, *a);
    assert_eq!(open[0].tool, "Bash");
    assert_eq!(open[0].input, r#"{"command":"ls"}"#);
    assert_eq!(open[0].state, ApprovalState::Open);
    eventually(&h.sink, "the room counts one request", async || {
        get_room_with(&core, room.clone())
            .await
            .unwrap()
            .room
            .needs_approval
            == 1
    })
    .await;

    // `b` works while `a` waits.
    let other = post(&core, &room, "b", "Check the totals.").await;
    wait_done(&h.sink, &core, &room, other, b).await;
    assert_eq!(
        state_of(&core, &room, "a").await,
        MemberState::NeedsApproval
    );
    assert_eq!(
        delivery(&core, &room, task, a).await,
        Some(DeliveryState::InTurn)
    );

    answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    wait_done(&h.sink, &core, &room, task, a).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::Idle).await;
    assert_eq!(
        answers(&h.fake, a),
        vec![(PermissionId::from("p1"), Decision::Allow)]
    );
    assert_eq!(
        changes(&h.sink, &open[0].id),
        vec![ApprovalState::Open, ApprovalState::Allowed]
    );
    assert_eq!(
        permission_rows(&core, a).await,
        vec![
            ("open".to_owned(), "app".to_owned()),
            ("allowed".to_owned(), "human".to_owned()),
        ]
    );
    assert!(list_approvals_with(&core).await.unwrap().is_empty());
    h.shut_down(&core).await;
}

/// A request in the first turn makes the member `needs_approval`, and the
/// answer gives back `starting`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_in_a_first_turn_goes_back_to_starting() {
    let h = Harness::new();
    h.fake.script_for_text(
        &prompt_of("a"),
        FakeScript {
            first_turn: turn(vec![ask("p1", "ls")]),
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let snapshot = create_room_with(
        &core,
        NewRoom {
            full_auto: false,
            name: "first".to_owned(),
            brief: "The brief.".to_owned(),
            repo_path: h.repo.to_string_lossy().into_owned(),
            agents: vec![NewAgent {
                about: String::new(),
                name: "a".to_owned(),
                role: "the a".to_owned(),
                provider: ProviderId::from(PROVIDER),
                model: None,
                effort: None,
                prompt: prompt_of("a"),
                is_moderator: false,
                worktree: false,
                permission_preset: PermissionPreset::EditWorktree,
                context_policy: None,
                compact_threshold: None,
            }],
            base_branch: None,
            settings: RoomSettings::default(),
            moderator: Some(moderator()),
        },
    )
    .await
    .unwrap();
    let room = snapshot.room.id;
    let a = snapshot
        .members
        .iter()
        .find(|member| member.name == "a")
        .unwrap()
        .id
        .clone();
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    let open = wait_open(&h.sink, &core, 1).await;
    answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    // The events can come after the rows: wait for the event of `idle`.
    let expected = [
        MemberState::NeedsApproval,
        MemberState::Starting,
        MemberState::Idle,
    ];
    eventually(&h.sink, "a is idle after the answer", async || {
        let seen = states(&h.sink, &a);
        seen.iter()
            .position(|state| *state == MemberState::NeedsApproval)
            .is_some_and(|from| seen[from..] == expected)
    })
    .await;
    h.shut_down(&core).await;
}

/// Two requests are open at one time. An answer to one keeps the member
/// `needs_approval`; the deny gives its reason to the driver.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_requests_are_open_at_one_time() {
    let h = Harness::new();
    h.script(
        "a",
        vec![turn(vec![ask_and_go_on("p1", "rm a"), ask("p2", "rm b")])],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let task = post(&core, &room, "a", "Remove the files.").await;
    let open = wait_open(&h.sink, &core, 2).await;
    let (p1, p2) = (row_of(&core, "p1").await, row_of(&core, "p2").await);
    // The list and each event name the member and its room (review round 1
    // of PR #298).
    for view in &open {
        assert_eq!(view.member_name.as_deref(), Some("a"));
        assert_eq!(view.room_name.as_deref(), Some("approvals"));
    }
    let events: Vec<_> = h
        .sink
        .events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::ApprovalChanged(view) => Some(view),
            _ => None,
        })
        .collect();
    assert!(!events.is_empty());
    for view in &events {
        assert_eq!(
            (view.member_name.as_deref(), view.room_name.as_deref()),
            (Some("a"), Some("approvals"))
        );
    }

    answer_approval_with(
        &core,
        p1.clone(),
        ApprovalAnswer::Deny {
            reason: Some("keep a".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(wait_open(&h.sink, &core, 1).await[0].id, p2);
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    answer_approval_with(&core, p2.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    wait_done(&h.sink, &core, &room, task, a).await;
    assert_eq!(
        answers(&h.fake, a),
        vec![
            (
                PermissionId::from("p1"),
                Decision::Deny {
                    reason: Some("keep a".to_owned())
                }
            ),
            (PermissionId::from("p2"), Decision::Allow),
        ]
    );
    let row = core.store().approval(&p1).await.unwrap().unwrap();
    assert_eq!(row.state, ApprovalState::Denied);
    assert_eq!(row.reason.as_deref(), Some("keep a"));
    h.shut_down(&core).await;
}

/// Always allow keeps a rule: the next request with the same key gets
/// `Allow` with no tray row, and the transcript names the rule. A revoke
/// stops the rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rule_answers_with_no_row_until_a_revoke() {
    let h = Harness::new();
    h.script(
        "a",
        vec![
            turn(vec![ask("p1", "cargo test")]),
            turn(vec![ask("p2", "cargo test")]),
            turn(vec![ask("p3", "cargo test")]),
        ],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];

    let first = post(&core, &room, "a", "Run the tests.").await;
    let open = wait_open(&h.sink, &core, 1).await;
    answer_approval_with(
        &core,
        open[0].id.clone(),
        ApprovalAnswer::AlwaysAllow {
            choice: "exact".to_owned(),
        },
    )
    .await
    .unwrap();
    wait_done(&h.sink, &core, &room, first, a).await;
    let rules = list_approval_rules_with(&core, a.clone()).await.unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, open[0].id);
    // #577: the answer wrote the rule, so the command told the other screens.
    assert_eq!(rule_events(&h.sink), 1);

    let second = post(&core, &room, "a", "Run the tests again.").await;
    wait_done(&h.sink, &core, &room, second, a).await;
    assert_eq!(
        answers(&h.fake, a),
        vec![
            (PermissionId::from("p1"), Decision::Allow),
            (PermissionId::from("p2"), Decision::Allow),
        ]
    );
    // No row for the second request.
    assert!(core.store().open_approvals().await.unwrap().is_empty());
    let asked = |sink: &Sink| {
        states(sink, a)
            .iter()
            .filter(|state| **state == MemberState::NeedsApproval)
            .count()
    };
    assert_eq!(asked(&h.sink), 1, "only the first request asked");
    assert!(
        permission_rows(&core, a)
            .await
            .contains(&("allowed".to_owned(), "rule".to_owned()))
    );

    revoke_approval_rule_with(&core, rules[0].id.clone())
        .await
        .unwrap();
    assert!(
        list_approval_rules_with(&core, a.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rule_events(&h.sink), 2);
    // The revoke reaches the actor as `RulesChanged` with no reply. A wake
    // of a new message does not wait for it, so a request of the next turn
    // can come first (the CI runs of 3a2d325). Stop turn goes through the
    // same inbox after it and has a reply: its `NotRunning` tells that the
    // machine has the new rules.
    let barrier = stop_turn_with(&core, a.clone()).await.unwrap_err();
    assert_eq!(barrier.kind, ErrorKind::Invalid);
    let third = post(&core, &room, "a", "Run the tests a third time.").await;
    let open = wait_open(&h.sink, &core, 1).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    wait_done(&h.sink, &core, &room, third, a).await;
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// #577: the answer says if the store kept the rule
// ---------------------------------------------------------------------------

/// The `data://changed` events of the "Always allow" rules.
fn rule_events(sink: &Sink) -> usize {
    sink.events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                UiEvent::DataChanged(DataChanged {
                    part: DataPart::ApprovalRules
                })
            )
        })
        .count()
}

/// The decision rows of the human in the transcript of `member` (#577).
async fn human_rows(core: &Core, member: &MemberId) -> Vec<String> {
    permission_rows(core, member)
        .await
        .into_iter()
        .filter(|(_, by)| by == "human")
        .map(|(decision, _)| decision)
        .collect()
}

/// Waits until the last state of `member` in the events is `state`.
/// `wait_state` reads the store, and the hub writes the status before it
/// sends its event, so a count of the events after `wait_state` alone can
/// miss that event (review round 3 of PR #588, P1-1).
async fn wait_state_event(sink: &Sink, member: &MemberId, state: MemberState) {
    eventually(
        sink,
        &format!("the last event state is {state:?}"),
        async || states(sink, member).last() == Some(&state),
    )
    .await;
}

/// The count of the `MemberChanged` events of `member`, with each repeat.
fn member_events(sink: &Sink, member: &MemberId) -> usize {
    sink.events()
        .iter()
        .filter(|event| matches!(event, UiEvent::MemberChanged(view) if view.id == *member))
        .count()
}

/// After a failed answer, at once: the member is still `needs_approval`
/// (it never showed `running`: the states are `before`), the status of the
/// reopen is the only status write of the answer and came before the reply
/// (`events_before` + 1: the hub sends its event before it answers), and
/// the transcript has no decision row of the human (#577, review round 2
/// of PR #588).
async fn assert_still_asks(
    h: &Harness,
    core: &Core,
    room: &RoomId,
    member: &MemberId,
    before: &[MemberState],
    events_before: usize,
) {
    assert_eq!(member_events(&h.sink, member), events_before + 1);
    assert_eq!(state_of(core, room, "a").await, MemberState::NeedsApproval);
    assert_eq!(states(&h.sink, member), before);
    assert_eq!(human_rows(core, member).await, Vec::<String>::new());
}

/// The trigger that fails each write of the answer `state` (#577).
fn fail_answers(state: &str) -> String {
    format!(
        "CREATE TRIGGER test_fault_answer BEFORE UPDATE OF state ON approvals \
         WHEN NEW.state = '{state}' BEGIN SELECT RAISE(ABORT, 'test fault: answer'); END"
    )
}

/// #577: the store fails the write of an "Always allow" answer. The human
/// gets an error with a text that says that no rule was kept, no rule
/// exists, the agent got no answer and no `data://changed` goes. The
/// request is open again before the reply: a second failed answer at once
/// gets the same error (not "ended"), and an answer at once after the fault
/// keeps the rule, reaches the agent one time and sends one event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_write_of_always_allow_tells_the_human_and_an_answer_at_once_keeps_the_rule() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "cargo test")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let task = post(&core, &room, "a", "Run the tests.").await;
    let open = wait_open(&h.sink, &core, 1).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    h.sql(&fail_answers("allowed")).await;
    let always = ApprovalAnswer::AlwaysAllow {
        choice: "exact".to_owned(),
    };
    wait_state_event(&h.sink, a, MemberState::NeedsApproval).await;
    let before = states(&h.sink, a);

    for _ in 0..3 {
        let events_before = member_events(&h.sink, a);
        let error = answer_approval_with(&core, open[0].id.clone(), always.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Database);
        assert_eq!(
            error.message,
            SupervisorError::NotRecorded { rule: true }.to_string()
        );
        assert!(error.message.contains("the app kept no rule"), "{error:?}");
        assert!(
            error
                .message
                .ends_with("The request is still open: answer it again."),
            "{error:?}"
        );
        // The row stays open in the tray.
        let rows = list_approvals_with(&core).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, open[0].id);
        assert_eq!(rows[0].state, ApprovalState::Open);
        assert!(
            list_approval_rules_with(&core, a.clone())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(answers(&h.fake, a).is_empty(), "the agent got no answer");
        assert_eq!(rule_events(&h.sink), 0);
        assert_still_asks(&h, &core, &room, a, &before, events_before).await;
    }

    h.sql("DROP TRIGGER test_fault_answer").await;
    answer_approval_with(&core, open[0].id.clone(), always)
        .await
        .unwrap();
    wait_done(&h.sink, &core, &room, task, a).await;
    // One decision row: the answer that the store wrote and the agent got.
    assert_eq!(human_rows(&core, a).await, vec!["allowed".to_owned()]);
    let rules = list_approval_rules_with(&core, a.clone()).await.unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, open[0].id);
    assert_eq!(rule_events(&h.sink), 1);
    assert_eq!(
        answers(&h.fake, a),
        vec![(PermissionId::from("p1"), Decision::Allow)]
    );
    h.shut_down(&core).await;
}

/// #577: a failed write of Allow once or Deny gives the text with no rule.
/// The request is open again, and an answer at once after the fault
/// reaches the agent one time, with one decision row in the transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_write_of_allow_once_or_deny_gives_the_text_with_no_rule() {
    let cases = [
        (ApprovalAnswer::AllowOnce, "allowed", Decision::Allow),
        (
            ApprovalAnswer::Deny { reason: None },
            "denied",
            Decision::Deny { reason: None },
        ),
    ];
    for (answer, state, decision) in cases {
        let h = Harness::new();
        h.script("a", vec![turn(vec![ask("p1", "cargo test")])]);
        let core = h.start().await;
        let (room, ids) = h.room(&core, &["a"]).await;
        let a = &ids["a"];
        let task = post(&core, &room, "a", "Run the tests.").await;
        let open = wait_open(&h.sink, &core, 1).await;
        wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
        h.sql(&fail_answers(state)).await;
        wait_state_event(&h.sink, a, MemberState::NeedsApproval).await;
        let before = states(&h.sink, a);

        for _ in 0..3 {
            let events_before = member_events(&h.sink, a);
            let error = answer_approval_with(&core, open[0].id.clone(), answer.clone())
                .await
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Database, "{state}");
            assert_eq!(
                error.message,
                SupervisorError::NotRecorded { rule: false }.to_string(),
                "{state}"
            );
            assert!(!error.message.contains("rule"), "{error:?}");
            assert!(answers(&h.fake, a).is_empty(), "the agent got no answer");
            assert_eq!(list_approvals_with(&core).await.unwrap().len(), 1);
            assert_still_asks(&h, &core, &room, a, &before, events_before).await;
        }

        h.sql("DROP TRIGGER test_fault_answer").await;
        answer_approval_with(&core, open[0].id.clone(), answer)
            .await
            .unwrap();
        wait_done(&h.sink, &core, &room, task, a).await;
        assert_eq!(
            answers(&h.fake, a),
            vec![(PermissionId::from("p1"), decision)],
            "{state}"
        );
        assert_eq!(rule_events(&h.sink), 0);
        assert_eq!(human_rows(&core, a).await, vec![state.to_owned()]);
        h.shut_down(&core).await;
    }
}

/// #577: Stop turn in `needs_approval` whose `denied` record fails keeps its
/// own reply: the failed record goes only to the reply of a human answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_turn_whose_record_fails_keeps_its_own_reply() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "cargo test")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    post(&core, &room, "a", "Run the tests.").await;
    wait_open(&h.sink, &core, 1).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    h.sql(&fail_answers("denied")).await;
    stop_turn_with(&core, a.clone()).await.unwrap();
    h.sql("DROP TRIGGER test_fault_answer").await;
    h.shut_down(&core).await;
}

/// #577: the row of the request is not open when the actor writes the
/// "Always allow" answer (a conflict of the store). The human gets
/// `NotAnswerable`, no rule exists, the agent got no answer and no
/// `data://changed` goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn always_allow_that_meets_a_conflict_gives_an_error_and_no_rule() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "cargo test")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    post(&core, &room, "a", "Run the tests.").await;
    let open = wait_open(&h.sink, &core, 1).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
    // The row ends, and the actor does not know it.
    h.sql("UPDATE approvals SET state = 'closed' WHERE state = 'open'")
        .await;

    let error = answer_approval_with(
        &core,
        open[0].id.clone(),
        ApprovalAnswer::AlwaysAllow {
            choice: "exact".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(error.message, SupervisorError::NotAnswerable.to_string());
    assert!(
        list_approval_rules_with(&core, a.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(answers(&h.fake, a).is_empty(), "the agent got no answer");
    assert_eq!(rule_events(&h.sink), 0);
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// #499: "Always allow" for the start of a command
// ---------------------------------------------------------------------------

/// #499: a request of a shell command in the shape of a driver: the tool
/// name, the input and the shell facts. The key is the exact input, as each
/// driver makes it.
fn shell_request(id: &str, shape: Shape, line: &str) -> PermissionRequest {
    let (tool, input, unsandboxed) = match shape {
        // The shape of the Claude Code driver: the `Bash` tool, and the
        // line is the `command` of its input.
        Shape::Bash => ("Bash", json!({ "command": line }), false),
        // The shape of the Codex driver: the line is the script of the
        // shell wrapper, and each command runs with no sandbox.
        Shape::Wrapper => (
            "commandExecution",
            json!({ "command": format!("/bin/zsh -lc '{line}'") }),
            true,
        ),
    };
    PermissionRequest {
        id: PermissionId::from(id),
        tool: tool.to_owned(),
        key: json!({ "input": input, "tool": tool }).to_string(),
        input,
        note: None,
        shell: Some(ShellRequest {
            line: Some(line.to_owned()),
            unsandboxed,
        }),
    }
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    Bash,
    Wrapper,
}

fn shell_ask(id: &str, shape: Shape, line: &str) -> FakeStep {
    let PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    } = shell_request(id, shape, line);
    FakeStep::PermissionRequest {
        id,
        tool,
        input,
        key,
        note,
        shell,
    }
}

/// #499: "Always allow" on one `git commit` allows the next `git commit`
/// with another message, with no request. A chain with one command with no
/// rule asks. Both shapes of the drivers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn always_allow_of_the_first_words_allows_the_next_command_with_other_arguments() {
    for shape in [Shape::Bash, Shape::Wrapper] {
        let h = Harness::new();
        h.script(
            "a",
            vec![
                turn(vec![shell_ask("p1", shape, "git commit -m \"foo commit\"")]),
                turn(vec![shell_ask(
                    "p2",
                    shape,
                    "git commit -m 'another message'",
                )]),
                turn(vec![shell_ask("p3", shape, "git commit -m x && git push")]),
            ],
        );
        let core = h.start().await;
        let (room, ids) = h.room(&core, &["a"]).await;
        let a = &ids["a"];

        let first = post(&core, &room, "a", "Commit.").await;
        let open = wait_open(&h.sink, &core, 1).await;
        // The core offers the choices in order, with the proposal first.
        let choices: Vec<_> = open[0]
            .choices
            .iter()
            .map(|choice| (choice.id.as_str(), choice.proposal, choice.starts.clone()))
            .collect();
        assert_eq!(
            choices,
            [
                (
                    "first-words",
                    true,
                    vec![vec!["git".to_owned(), "commit".to_owned()]]
                ),
                ("first-word", false, vec![vec!["git".to_owned()]]),
                ("exact", false, Vec::new()),
            ],
            "{shape:?}"
        );
        assert_eq!(
            open[0].unsandboxed,
            matches!(shape, Shape::Wrapper),
            "{shape:?}"
        );
        answer_approval_with(
            &core,
            open[0].id.clone(),
            ApprovalAnswer::AlwaysAllow {
                choice: "first-words".to_owned(),
            },
        )
        .await
        .unwrap();
        wait_done(&h.sink, &core, &room, first, a).await;
        let rules = list_approval_rules_with(&core, a.clone()).await.unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].kind, RuleKind::Prefix);
        assert_eq!(
            rules[0].starts,
            vec![vec!["git".to_owned(), "commit".to_owned()]]
        );
        assert_eq!(rules[0].unsandboxed, matches!(shape, Shape::Wrapper));

        // Another message: the rule allows it with no row.
        let second = post(&core, &room, "a", "Commit again.").await;
        wait_done(&h.sink, &core, &room, second, a).await;
        assert!(core.store().open_approvals().await.unwrap().is_empty());

        // A chain with `git push`, which has no rule: it asks.
        let third = post(&core, &room, "a", "Commit and push.").await;
        let open = wait_open(&h.sink, &core, 1).await;
        wait_state(&h.sink, &core, &room, "a", MemberState::NeedsApproval).await;
        answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
            .await
            .unwrap();
        wait_done(&h.sink, &core, &room, third, a).await;
        assert_eq!(
            answers(&h.fake, a),
            vec![
                (PermissionId::from("p1"), Decision::Allow),
                (PermissionId::from("p2"), Decision::Allow),
                (PermissionId::from("p3"), Decision::Allow),
            ],
            "{shape:?}"
        );
        let rows = permission_rows(&core, a).await;
        assert_eq!(
            rows.iter()
                .filter(|row| *row == &("allowed".to_owned(), "rule".to_owned()))
                .count(),
            1,
            "{shape:?}: {rows:?}"
        );
        h.shut_down(&core).await;
    }
}

/// #499: an answer with a choice that the core did not offer gets
/// `invalid`. No rule, no answer to the driver, and the request stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_choice_that_the_core_did_not_offer_is_refused() {
    let h = Harness::new();
    h.script(
        "a",
        vec![turn(vec![shell_ask(
            "p1",
            Shape::Bash,
            "git commit -m \"$(rm -rf x)\"",
        )])],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let first = post(&core, &room, "a", "Commit.").await;
    let open = wait_open(&h.sink, &core, 1).await;
    // A line that is not certain: only the exact rule.
    let offered: Vec<_> = open[0].choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(offered, ["exact"]);
    for choice in ["first-words", "first-word", "git commit", ""] {
        let error = answer_approval_with(
            &core,
            open[0].id.clone(),
            ApprovalAnswer::AlwaysAllow {
                choice: choice.to_owned(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{choice:?}");
    }
    assert!(answers(&h.fake, a).is_empty());
    assert!(
        list_approval_rules_with(&core, a.clone())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(list_approvals_with(&core).await.unwrap().len(), 1);
    answer_approval_with(
        &core,
        open[0].id.clone(),
        ApprovalAnswer::AlwaysAllow {
            choice: "exact".to_owned(),
        },
    )
    .await
    .unwrap();
    wait_done(&h.sink, &core, &room, first, a).await;
    let rules = list_approval_rules_with(&core, a.clone()).await.unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].kind, RuleKind::Exact);
    h.shut_down(&core).await;
}

/// The driver closes a request, and the end of the turn closes one. An
/// answer after the close gets `invalid`, and no answer goes to the driver.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_by_the_driver_or_the_end_of_the_turn_refuses_a_later_answer() {
    let h = Harness::new();
    h.script(
        "a",
        vec![
            turn(vec![
                ask_and_go_on("p1", "ls"),
                FakeStep::Wait("closed".to_owned()),
                FakeStep::PermissionClosed(PermissionId::from("p1")),
            ]),
            turn(vec![
                ask_and_go_on("p2", "pwd"),
                FakeStep::Wait("ended".to_owned()),
            ]),
        ],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];

    for (gate, permission, body) in [("closed", "p1", "First."), ("ended", "p2", "Second.")] {
        let task = post(&core, &room, "a", body).await;
        wait_open(&h.sink, &core, 1).await;
        let row = row_of(&core, permission).await;
        h.fake.release(gate);
        wait_done(&h.sink, &core, &room, task, a).await;
        wait_state(&h.sink, &core, &room, "a", MemberState::Idle).await;
        assert_eq!(
            changes(&h.sink, &row),
            vec![ApprovalState::Open, ApprovalState::Closed]
        );
        let refused = answer_approval_with(&core, row, ApprovalAnswer::AllowOnce)
            .await
            .unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Invalid);
    }
    assert!(answers(&h.fake, a).is_empty());
    assert!(
        permission_rows(&core, a)
            .await
            .contains(&("closed".to_owned(), "app".to_owned()))
    );
    h.shut_down(&core).await;
}

/// A stop of the member (the room closes) closes its open request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stop_of_the_member_closes_its_request() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "ls")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    post(&core, &room, "a", "List the files.").await;
    wait_open(&h.sink, &core, 1).await;
    let row = row_of(&core, "p1").await;
    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    wait_open(&h.sink, &core, 0).await;
    // The actor emits the closed row after the store write: wait for it.
    eventually(&h.sink, "the closed row is emitted", async || {
        changes(&h.sink, &row) == vec![ApprovalState::Open, ApprovalState::Closed]
    })
    .await;
    assert!(answers(&h.fake, a).is_empty());
    h.shut_down(&core).await;
}

/// #593: an answer to a request of a room that the human closed gets the
/// text of a request that ended (`invalid`), not "the supervisor stopped".
/// The answer comes directly after Close (the actor still stops) and again
/// after the actor ended. The agent gets no answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_after_close_room_tells_that_the_request_ended() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "ls")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    post(&core, &room, "a", "List the files.").await;
    wait_open(&h.sink, &core, 1).await;
    let row = row_of(&core, "p1").await;
    set_room_state_with(&core, room.clone(), RoomAction::Close)
        .await
        .unwrap();
    let ended = SupervisorError::NotAnswerable.to_string();
    let early = answer_approval_with(&core, row.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap_err();
    assert_eq!(
        (early.kind, early.message.as_str()),
        (ErrorKind::Invalid, ended.as_str())
    );
    wait_state(&h.sink, &core, &room, "a", MemberState::Stopped).await;
    eventually(&h.sink, "the closed row is emitted", async || {
        changes(&h.sink, &row) == vec![ApprovalState::Open, ApprovalState::Closed]
    })
    .await;
    for answer in [
        ApprovalAnswer::AllowOnce,
        ApprovalAnswer::Deny { reason: None },
    ] {
        let late = answer_approval_with(&core, row.clone(), answer)
            .await
            .unwrap_err();
        assert_eq!(
            (late.kind, late.message.as_str()),
            (ErrorKind::Invalid, ended.as_str())
        );
    }
    assert!(answers(&h.fake, a).is_empty());
    h.shut_down(&core).await;
}

/// The startup closes each request that the last run left open, and emits
/// each row. The delivery of the turn runs again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_startup_closes_each_open_request() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![ask("p1", "ls")])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = ids["a"].clone();
    let task = post(&core, &room, "a", "List the files.").await;
    wait_open(&h.sink, &core, 1).await;
    let row = row_of(&core, "p1").await;
    // A crash: no shutdown step runs.
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("the abort waits for each task of the core");
    // The process of a real crash ends, and SQLite frees its locks at once.
    // Here the old core stays in this process: a write that the abort
    // stopped can keep the write lock of its connection until sqlx closes
    // that connection in the background. Then the startup close of the new
    // core waits for the busy timeout of each try and gives up at its time
    // limit (CI run 49443376368). Close the old connections first.
    core.store().close().await;
    drop(core);
    assert_eq!(h.fake.violations(), Vec::<String>::new());

    let (sink, fake, provider) = h.restarted();
    let core = start_core(&h.data, &sink, &fake, &provider).await;
    eventually(&sink, "the startup closes the row", async || {
        changes(&sink, &row) == vec![ApprovalState::Closed]
    })
    .await;
    assert!(core.store().open_approvals().await.unwrap().is_empty());
    wait_done(&sink, &core, &room, task, &a).await;
    shut_down(&core, &fake).await;
}

// ---------------------------------------------------------------------------
// Section 10.2
// ---------------------------------------------------------------------------

/// Stop turn in `running` interrupts the turn, and its delivery is `done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_turn_in_running_interrupts_and_finishes_the_delivery() {
    let h = Harness::new();
    h.script("a", vec![turn(vec![FakeStep::Wait("never".to_owned())])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let task = post(&core, &room, "a", "Work for a long time.").await;
    eventually(&h.sink, "the turn runs", async || {
        h.fake
            .calls(a)
            .iter()
            .filter(|call| matches!(call, FakeCall::Prompt(_)))
            .count()
            == 2
            && state_of(&core, &room, "a").await == MemberState::Running
    })
    .await;
    eventually(&h.sink, "Stop turn is accepted", async || {
        // The prompt call can still hold the driver: the stop stays asked,
        // and the human clicks again.
        let _ = stop_turn_with(&core, a.clone()).await;
        h.fake.calls(a).contains(&FakeCall::Interrupt)
            && delivery(&core, &room, task, a).await == Some(DeliveryState::Done)
    })
    .await;
    wait_state(&h.sink, &core, &room, "a", MemberState::Idle).await;
    // No turn runs now.
    let refused = stop_turn_with(&core, a.clone()).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid);
    h.shut_down(&core).await;
}

/// Stop turn in `needs_approval` answers `DenyAndStop` to each open request
/// first, then interrupts (decision 13). The rows are `denied` with the stop
/// reason.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_turn_in_needs_approval_denies_and_stops_each_request_first() {
    let h = Harness::new();
    h.script(
        "a",
        vec![turn(vec![ask_and_go_on("p1", "rm a"), ask("p2", "rm b")])],
    );
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let task = post(&core, &room, "a", "Remove the files.").await;
    wait_open(&h.sink, &core, 2).await;
    let (p1, p2) = (row_of(&core, "p1").await, row_of(&core, "p2").await);
    stop_turn_with(&core, a.clone()).await.unwrap();
    wait_done(&h.sink, &core, &room, task, a).await;
    wait_state(&h.sink, &core, &room, "a", MemberState::Idle).await;
    let tail: Vec<FakeCall> = h
        .fake
        .calls(a)
        .into_iter()
        .filter(|call| matches!(call, FakeCall::AnswerPermission(..) | FakeCall::Interrupt))
        .collect();
    assert_eq!(
        tail,
        vec![
            FakeCall::AnswerPermission(PermissionId::from("p1"), Decision::DenyAndStop),
            FakeCall::AnswerPermission(PermissionId::from("p2"), Decision::DenyAndStop),
            FakeCall::Interrupt,
        ]
    );
    for row in [&p1, &p2] {
        let approval = core.store().approval(row).await.unwrap().unwrap();
        assert_eq!(approval.state, ApprovalState::Denied);
        assert_eq!(approval.reason.as_deref(), Some("stopped by the human"));
        assert_eq!(
            changes(&h.sink, row),
            vec![ApprovalState::Open, ApprovalState::Denied]
        );
    }
    h.shut_down(&core).await;
}

/// With the capability `interrupt` off, Stop turn is `invalid` and the
/// driver gets no call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_turn_with_the_capability_off_is_invalid() {
    let h = Harness::new();
    let mut capabilities = h.provider.capabilities();
    capabilities.interrupt = false;
    h.fake.set_capabilities(capabilities);
    h.script("a", vec![turn(vec![FakeStep::Wait("go".to_owned())])]);
    let core = h.start().await;
    let (room, ids) = h.room(&core, &["a"]).await;
    let a = &ids["a"];
    let task = post(&core, &room, "a", "Work.").await;
    wait_state(&h.sink, &core, &room, "a", MemberState::Running).await;
    let refused = stop_turn_with(&core, a.clone()).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid);
    h.fake.release("go");
    wait_done(&h.sink, &core, &room, task, a).await;
    assert!(!h.fake.calls(a).contains(&FakeCall::Interrupt));
    h.shut_down(&core).await;
}
