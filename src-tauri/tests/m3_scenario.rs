//! The M3 scenario (issue #284; PRD 13, M3 "done when"; `docs/design-m3.md`,
//! section 14.1).
//!
//! The test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the hub, the bus on loopback, the supervisor and the
//! provider service. The agents are `FakeProvider` agents of three provider
//! IDs: one with each M3 capability, one with `compact` and no
//! `compact_keep`, and one with no `compact`. They call the bus over HTTP
//! with an MCP client (`HttpFakeBus`), with the bus URL of their
//! `LaunchConfig`, as a CLI does.
//!
//! The test drives the core only through the functions behind the Tauri
//! commands, and reads the events of a sink, the calls of the fakes and the
//! rows of the store. It has no sleep: each wait is for an event or a row,
//! with the time limit of `common::WAIT`, and the gates of `FakeControl`
//! make each interleaving exact. A crash is `Core::abort` and a new core on
//! the same data directory, with the same fake providers: their scripts and
//! their lists of calls go on over the crash. No test runs a real CLI.
//!
//! The parts of the main test, with the steps of section 14.1 and the items
//! of issue #293:
//!
//! 1. **Adopt** (step 1). The session list leaves out the session of an
//!    agent of another room. An adopt whose resume fails writes no session
//!    row, and the `adopt_session` check refuses a second adopt of the ID in
//!    both rooms. A removed member with no session row frees the ID; a
//!    removed member with a session row does not (D9). Retry resumes the
//!    session with no `start`. A crash in the adoption turn sends that turn
//!    again, with the instructions between the `instructions` lines. The
//!    adopted agent answers a question from its script.
//! 2. **Start fresh** from `error`: a new session, and the meter of the old
//!    session is gone.
//! 3. **Approvals** (step 2): a request blocks only its own agent; the tray
//!    row has the names of the member and of the room; Always allow keeps a
//!    rule for the exact action only; Deny with a reason; a revoke; Stop turn
//!    while a request waits.
//! 4. **Edit** of each field, together with a message (step 5): no turn with
//!    the old settings, and the `[you]` block.
//! 5. **Compact** (step 3): the threshold policy, the measure, the update
//!    blocks again, the card in each start; Compact with no `compact_keep`
//!    (the `[keep]` block) and with no `compact` (a restart with handoff).
//! 6. **Handoff** (step 4): the moderator compacts the agent on the policy
//!    `manual` and restarts itself with the control tools of #459
//!    (`docs/design-agent-view.md`, sections 6.5 and 6.8), and a crash
//!    between the note and the new session keeps the note for the next
//!    start.
//! 7. **Edit and stop** (step 5): `set_model` before the next prompt,
//!    `RestartNeeded` resumes the same session, Stop turn of a running turn.
//! 8. **Paused room** (step 6, decision 12): a compaction of the human runs
//!    in `held`; a threshold request waits until Resume.
//! 9. **Crash** with an open request (step 7): the startup closes it, no
//!    member stays in `needs_approval`, and the delivery runs again.
//! 10. **Invariants**: `seq` has no gaps, each delivery is `done` or
//!     `failed`, no removed member has an open session row, each member has
//!     at most one open session row, no request is open, and the fakes saw
//!     no break of the driver contract.
//!
//! The second test covers the one-time `FullAutoNotice` of an M1 or M2
//! agent (decision 8): only the M3 migration writes it.

mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    add_member_with, answer_approval_with, compact_member_with, create_room_with, edit_member_with,
    get_member_settings_with, get_room_with, list_approval_rules_with, list_approvals_with,
    list_sessions_with, post_message_with, read_messages_with, read_room_events_with,
    remove_member_with, retry_member_with, revoke_approval_rule_with, set_room_state_with,
    start_fresh_with, stop_turn_with, update_room_with,
};
use ai_chatrooms::drivers::fake::{
    FAKE_MODEL, FakeBus, FakeCall, FakeControl, FakeFailure, FakeProvider, FakeResume, FakeScript,
    FakeStart, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{
    Capabilities, CompactionCause, Decision, DriverEvent, DriverFactory, SessionSummary,
};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::HubError;
use ai_chatrooms::model::{
    AdoptSession, AgentSettings, ApprovalAnswer, ApprovalId, ApprovalState, ApprovalView, CatchUp,
    CatchUpKind, ContextPolicy, ContextTrigger, ControlKind, DeliveryState, Effort, HoldReason,
    MemberId, MemberState, MemberView, MessageDraft, NewAgent, NewMember, NewRoom, PermissionId,
    PermissionPreset, ProviderId, QueuedContext, RestartReason, RoomAction, RoomEventKind,
    RoomEventView, RoomId, RoomPatch, RoomSettings, Route, SessionId, SessionOrigin, TurnEventKind,
    TurnState,
};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig};
use ai_chatrooms::store::{DATABASE_FILE, MIGRATOR};
use common::{HttpFakeBus, Sink, WAIT, eventually, eventually_or};
use serde_json::json;
use tempfile::TempDir;

/// The preset that the Edit form loads (`get_member_settings`): the
/// expected preset of `edit_member` (phone issue 1.3;
/// `docs/design-phone.md`, section 11.2).
async fn loaded_preset(core: &Core, member: &MemberId) -> PermissionPreset {
    get_member_settings_with(core, member.clone())
        .await
        .unwrap()
        .permission_preset
}

/// The provider with each M3 capability.
const P_MAIN: &str = "fake";
/// `compact` and no `compact_keep`.
const P_NO_KEEP: &str = "fake-no-keep";
/// No `compact`.
const P_NO_COMPACT: &str = "fake-no-compact";
/// M5 (`docs/design-m5.md`, section 13.1): the provider of the moderator of a
/// room with no marked agent. It has no script, so it allows each gate item.
const P_MOD: &str = "fake-mod";
/// The moderator of a room with no marked agent.
const MODERATOR: &str = "moderator";

const MAIN: &str = "main";
const OTHER: &str = "other";

// The agents of the room "main".
const LEAD: &str = "lead";
const A: &str = "a";
const B: &str = "b";
const C: &str = "c";
const MANUAL: &str = "manual";
const E: &str = "e";
const F: &str = "f";
const NK: &str = "nk";
const NC: &str = "nc";
const ADOPTER: &str = "adopter";
// The agents of the room "other".
const O1: &str = "o1";
const TEMP: &str = "temp";
const FREE2: &str = "free2";

/// The vendor IDs of the sessions that the CLI lists.
const V_ADOPT: &str = "vendor-adopt";
const V_FREE: &str = "vendor-free";

/// The first line of the adopted first turn (`templates/adopt_first_turn.txt`).
const ADOPT_TEXT: &str = "You are now a member of this room.";
/// The first line of the Start fresh first turn (`templates/start_fresh.txt`).
const START_FRESH_TEXT: &str = "Your earlier session was lost.";
/// The start of the handoff request (`templates/handoff_request.txt`).
const HANDOFF_REQUEST: &str = "Write a handoff note";
/// The start of the handoff first turn (`templates/handoff_first_turn.txt`).
const HANDOFF_FIRST: &str = "Your context was restarted.";
/// The line of `machine::context::DEFAULT_KEEP_LINE` (section 8.3).
const KEEP_LINE: &str = "Keep: your name and role, the room rules, the current task, the open \
                         questions and the commit hashes.";
/// The reason of a Stop turn (section 10.2).
const STOP_REASON: &str = "stopped by the human";

const ADOPT_QUESTION: &str = "adopter: what did you do before you joined?";
const ADOPT_ANSWER: &str = "adopter: I wrote the parser before I joined.";
const B_DONE: &str = "b: the totals are checked.";
const DENY_REASON: &str = "do not publish from this branch";
const NEW_BRIEF: &str = "The new brief of main: ship the parser.";
const E_ROLE: &str = "the editor";
const E_PROMPT: &str = "agent-prompt-of-e, edited: review each change twice.";
const NK_KEEP: &str = "keep the list of open bugs";
const NC_NOTE: &str = "nc note: the export is half done.";
const LEAD_NOTE: &str = "lead note: route the parser work to b.";
const B_KEEP: &str = "keep the plan of the parser";

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

/// The member ID of the driver of a session task (`supervisor/sessions.rs`).
fn sessions_member() -> MemberId {
    MemberId::from(format!("sessions:{P_MAIN}"))
}

fn provider_of(name: &str) -> &'static str {
    match name {
        NK => P_NO_KEEP,
        NC => P_NO_COMPACT,
        _ => P_MAIN,
    }
}

fn capabilities_of(provider: &str) -> Capabilities {
    Capabilities {
        resume: true,
        list_sessions: true,
        compact: provider != P_NO_COMPACT,
        compact_keep: provider == P_MAIN,
        set_model_live: true,
        effort_levels: Effort::ALL.to_vec(),
        reports_context_usage: true,
        permission_requests: true,
        interrupt: true,
        ..Capabilities::default()
    }
}

// ---------------------------------------------------------------------------
// The scripts
// ---------------------------------------------------------------------------

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

fn wait(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn send(to: &str, body: &str) -> FakeStep {
    FakeStep::Send {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
    }
}

fn usage(tokens: u64, window: Option<u64>) -> FakeStep {
    FakeStep::Usage {
        context_tokens: tokens,
        context_window: window,
        input: 1,
        output: 1,
    }
}

/// #459: a control tool of the moderator on `member`.
fn control(tool: &str, member: &str) -> FakeStep {
    FakeStep::Tool {
        tool: tool.to_owned(),
        args: json!({ "member": member }),
    }
}

/// A request for the command `command` that the turn waits for. The key is
/// the canonical JSON of the tool and the input, as a driver gives it.
fn ask(id: &str, command: &str) -> FakeStep {
    FakeStep::PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".to_owned(),
        input: json!({ "command": command }),
        key: json!({ "command": command, "tool": "Bash" }).to_string(),
        note: None,
        shell: None,
    }
}

const TESTS: &str = "cargo test";
const PUBLISH: &str = "cargo publish";

/// The script of each agent that takes its script by its prompt.
fn scripts() -> Vec<(&'static str, FakeScript)> {
    vec![
        (
            LEAD,
            FakeScript {
                // The start of the session after the handoff never returns:
                // the core crashes there (part 6).
                starts: vec![
                    FakeStart::Ok {
                        route: Route::Subscription,
                    },
                    FakeStart::Hang,
                ],
                turns: vec![
                    // #459: the control tools of the moderator (part 6).
                    turn(vec![control("compact", MANUAL), control("restart", LEAD)]),
                    // The handoff request turn.
                    turn(vec![FakeStep::Text(LEAD_NOTE.to_owned())]),
                ],
                ..FakeScript::default()
            },
        ),
        (
            A,
            FakeScript {
                turns: vec![
                    turn(vec![
                        ask("p1", TESTS),
                        FakeStep::Text("tests pass".to_owned()),
                    ]),
                    turn(vec![ask("p2", TESTS), ask("p3", PUBLISH)]),
                    turn(vec![ask("p4", TESTS)]),
                    turn(vec![ask("p5", TESTS)]),
                    turn(vec![ask("p6", TESTS)]),
                ],
                ..FakeScript::default()
            },
        ),
        (
            B,
            FakeScript {
                turns: vec![
                    turn(vec![wait("b-step2"), send("human", B_DONE)]),
                    turn(vec![usage(80, Some(100))]),
                ],
                calls: vec![
                    // The threshold compaction: the confirmation, then the
                    // measure.
                    FakeStep::Compacted {
                        cause: CompactionCause::Requested,
                        before: Some(80),
                    },
                    usage(30, Some(100)),
                    FakeStep::CompactResult(Ok(())),
                    FakeStep::SetPresetResult(Err(FakeFailure::RestartNeeded)),
                ],
                ..FakeScript::default()
            },
        ),
        (
            C,
            FakeScript {
                turns: vec![
                    turn(vec![wait("c-step2")]),
                    turn(vec![]),
                    turn(vec![wait("never")]),
                    turn(vec![wait("c-pause")]),
                ],
                ..FakeScript::default()
            },
        ),
        (
            E,
            FakeScript {
                turns: vec![turn(vec![usage(80, Some(100))])],
                ..FakeScript::default()
            },
        ),
        (
            NC,
            FakeScript {
                // The handoff request turn.
                turns: vec![turn(vec![FakeStep::Text(NC_NOTE.to_owned())])],
                ..FakeScript::default()
            },
        ),
        (
            ADOPTER,
            FakeScript {
                resumes: vec![FakeResume::Fail],
                turns: vec![
                    // The adoption turn; the core crashes in it.
                    turn(vec![wait("adopt-turn")]),
                    // The adoption turn again, after the crash.
                    turn(vec![]),
                    turn(vec![send("human", ADOPT_ANSWER)]),
                ],
                ..FakeScript::default()
            },
        ),
        (
            TEMP,
            FakeScript {
                resumes: vec![FakeResume::Fail],
                ..FakeScript::default()
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

struct Fake {
    provider: Arc<FakeProvider>,
    control: FakeControl,
}

struct Harness {
    _dir: TempDir,
    data: PathBuf,
    repo: PathBuf,
    /// In the order of `P_MAIN`, `P_NO_KEEP`, `P_NO_COMPACT`, `P_MOD`.
    fakes: Vec<(&'static str, Fake)>,
    bus: Arc<HttpFakeBus>,
    /// The sink of the core that runs now.
    sink: Mutex<Arc<Sink>>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The real path, so that each path that the core compares is equal.
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let data = root.join("data");
        let repo = root.join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let bus = Arc::new(HttpFakeBus::default());
        let fakes = [P_MAIN, P_NO_KEEP, P_NO_COMPACT, P_MOD]
            .into_iter()
            .map(|id| {
                let (provider, control) = FakeProvider::new(id);
                control.set_capabilities(capabilities_of(id));
                control.bus(bus.clone() as Arc<dyn FakeBus>);
                (id, Fake { provider, control })
            })
            .collect();
        let h = Self {
            _dir: dir,
            data,
            repo,
            fakes,
            bus,
            sink: Mutex::new(Arc::new(Sink::default())),
        };
        for (name, script) in scripts() {
            h.control(name).script_for_text(&prompt_of(name), script);
        }
        h
    }

    fn repo_text(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    fn fake(&self, provider: &str) -> &FakeControl {
        &self
            .fakes
            .iter()
            .find(|(id, _)| *id == provider)
            .unwrap()
            .1
            .control
    }

    /// The fake of the agent `name`.
    fn control(&self, name: &str) -> &FakeControl {
        self.fake(provider_of(name))
    }

    fn main(&self) -> &FakeControl {
        self.fake(P_MAIN)
    }

    fn sink(&self) -> Arc<Sink> {
        self.sink.lock().unwrap().clone()
    }

    /// Starts a core on the data directory, with a new sink.
    async fn start(&self) -> Core {
        let sink = Arc::new(Sink::default());
        *self.sink.lock().unwrap() = sink.clone();
        let ids: Vec<ProviderId> = self
            .fakes
            .iter()
            .map(|(id, _)| ProviderId::from(*id))
            .collect();
        let config = CoreConfig::new(
            "test",
            "0",
            &self.data,
            self.fakes
                .iter()
                .map(|(_, fake)| fake.provider.clone() as Arc<dyn DriverFactory>)
                .collect(),
            sink as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &ids),
        );
        let core = Core::start_with(config).await.unwrap();
        for (_, fake) in &self.fakes {
            fake.control.hold_core_token(core.weak_token());
        }
        core
    }

    /// A crash of the app: no shutdown step runs. Then a new core on the
    /// same data directory.
    ///
    /// The old store closes before the new core starts, as in the crash
    /// tests of `tests/supervisor.rs` (issue #352). A real crash ends each
    /// connection with the process. A connection of the old core that is
    /// still open can keep the write lock until its background close, and
    /// the startup of the new core then waits out the busy timeout.
    async fn crash(&self, core: Core) -> Core {
        tokio::time::timeout(WAIT, core.abort())
            .await
            .expect("the abort waits for each task of the core");
        tokio::time::timeout(WAIT, core.store().close())
            .await
            .expect("the old store closes");
        drop(core);
        for (id, fake) in &self.fakes {
            assert_eq!(fake.control.live_tasks(), 0, "{id}");
            assert_eq!(fake.control.violations(), Vec::<String>::new(), "{id}");
        }
        self.start().await
    }

    /// Shuts the core down in its limit, and checks that the fakes left no
    /// task and saw no break of the driver contract.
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
        for (id, fake) in &self.fakes {
            assert_eq!(fake.control.live_tasks(), 0, "{id}");
            assert_eq!(fake.control.violations(), Vec::<String>::new(), "{id}");
        }
    }

    /// Waits until `check` is true: at each event of the sink, and at the
    /// latest after `common::RECHECK`. Fails after `common::WAIT`.
    async fn until(&self, what: &str, check: impl AsyncFnMut() -> bool) {
        eventually(&self.sink(), what, check).await;
    }

    async fn wait_state(&self, core: &Core, room: &RoomId, name: &str, state: MemberState) {
        eventually_or(
            &self.sink(),
            &format!("{name} is {state:?}"),
            async || member(core, room, name).await.state == state,
            async || describe_members(core, room).await,
        )
        .await;
    }

    async fn wait_done(&self, core: &Core, room: &RoomId, seq: i64, member: &MemberId) {
        eventually_or(
            &self.sink(),
            &format!("the delivery of #{seq} is done"),
            async || {
                delivery(core, room, seq, member).await.map(|d| d.0) == Some(DeliveryState::Done)
            },
            async || describe_members(core, room).await,
        )
        .await;
    }

    /// Waits until each agent of the room is `idle` with nothing pending, no
    /// delivery of the room is `pending` or `in_turn`, and no turn row of an
    /// agent is `running`.
    async fn wait_at_rest(&self, core: &Core, room: &RoomId) {
        eventually_or(
            &self.sink(),
            "each agent is idle, no delivery is open and no turn runs",
            async || at_rest(core, room).await,
            async || describe_members(core, room).await,
        )
        .await;
    }

    /// Waits until the tray holds `count` open requests, and returns them.
    async fn wait_open(&self, core: &Core, count: usize) -> Vec<ApprovalView> {
        self.until(&format!("{count} open requests"), async || {
            list_approvals_with(core).await.unwrap().len() == count
        })
        .await;
        list_approvals_with(core).await.unwrap()
    }

    /// Posts to `name` and waits until the delivery is done. Returns the
    /// `seq` and the text of the prompt that carried the message.
    async fn delivery_turn(
        &self,
        core: &Core,
        room: &RoomId,
        name: &str,
        member: &MemberId,
        body: &str,
    ) -> (i64, String) {
        let seq = post(core, room, name, body).await;
        self.wait_done(core, room, seq, member).await;
        let text = prompts(self.control(name), member)
            .into_iter()
            .rev()
            .find(|text| text.contains(body))
            .expect("the turn input holds the message");
        (seq, text)
    }
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

fn agent(name: &str, preset: PermissionPreset) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: format!("the {name}"),
        provider: ProviderId::from(provider_of(name)),
        model: None,
        effort: None,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree: false,
        permission_preset: preset,
        context_policy: None,
        compact_threshold: None,
    }
}

fn no_catch_up() -> CatchUp {
    CatchUp {
        kind: CatchUpKind::None,
        count: 0,
    }
}

fn adopting(name: &str, session: &str, cwd: &str, terminal_closed: bool) -> NewMember {
    NewMember {
        agent: agent(name, PermissionPreset::EditWorktree),
        catch_up: no_catch_up(),
        adopt: Some(AdoptSession {
            session_id: SessionId::from(session),
            cwd: cwd.to_owned(),
            terminal_closed,
        }),
    }
}

fn summary(id: &str, first_prompt: &str, cwd: &Path, last_active: i64) -> SessionSummary {
    SessionSummary {
        id: SessionId::from(id),
        first_prompt: first_prompt.to_owned(),
        cwd: cwd.to_path_buf(),
        last_active,
    }
}

/// The settings of a member as the Edit dialog sends them, with its prompt.
fn settings_of(view: &MemberView, prompt: &str) -> AgentSettings {
    AgentSettings {
        about: String::new(),
        role: view.role.clone(),
        prompt: prompt.to_owned(),
        model: view.model.clone(),
        effort: view.effort,
        permission_preset: view.permission_preset.unwrap(),
        context_policy: view.context_policy,
        compact_threshold: view.compact_threshold,
    }
}

async fn create_room(
    core: &Core,
    name: &str,
    repo: &Path,
    agents: Vec<NewAgent>,
) -> (RoomId, HashMap<String, MemberId>) {
    create_room_with_settings(core, name, repo, agents, RoomSettings::default()).await
}

/// As [`create_room`], with the room settings `settings`.
async fn create_room_with_settings(
    core: &Core,
    name: &str,
    repo: &Path,
    agents: Vec<NewAgent>,
    settings: RoomSettings,
) -> (RoomId, HashMap<String, MemberId>) {
    // M5: the marked agent moves to `moderator`. A room with no marked agent
    // gets a moderator of `P_MOD`.
    let mut spec = NewRoom {
        full_auto: false,
        name: name.to_owned(),
        brief: format!("The brief of {name}."),
        repo_path: repo.to_string_lossy().into_owned(),
        agents,
        base_branch: None,
        settings,
        moderator: None,
    }
    .upgraded();
    if spec.moderator.is_none() {
        spec.moderator = Some(ai_chatrooms::model::NewModerator {
            name: MODERATOR.to_owned(),
            settings: ai_chatrooms::model::ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(P_MOD),
                model: None,
                effort: None,
                prompt: format!("the moderator of {name}"),
                context_policy: None,
                compact_threshold: None,
            },
        });
    }
    let snapshot = create_room_with(core, spec).await.unwrap();
    let ids = snapshot
        .members
        .iter()
        .map(|member| (member.name.clone(), member.id.clone()))
        .collect();
    (snapshot.room.id, ids)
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

async fn member(core: &Core, room: &RoomId, name: &str) -> MemberView {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
}

/// The state and the attempts of the delivery of `seq` to `member`.
async fn delivery(
    core: &Core,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
) -> Option<(DeliveryState, u32)> {
    core.store()
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .map(|delivery| (delivery.state, delivery.attempts))
}

/// The member has a turn row in `running`.
async fn turn_runs(core: &Core, member: &MemberId) -> bool {
    core.store()
        .supervisor()
        .turns_of(member)
        .await
        .unwrap()
        .iter()
        .any(|turn| turn.state == TurnState::Running)
}

async fn at_rest(core: &Core, room: &RoomId) -> bool {
    let snapshot = get_room_with(core, room.clone()).await.unwrap();
    let active = || snapshot.members.iter().filter(|m| !m.removed);
    if !active().all(|member| {
        member.name == "human"
            || (member.state == MemberState::Idle && member.pending_deliveries == 0)
    }) {
        return false;
    }
    for message in read_messages_with(core, room.clone(), Some(0), None)
        .await
        .unwrap()
    {
        let deliveries = core.store().deliveries(room, message.seq).await.unwrap();
        if deliveries.iter().any(|delivery| {
            matches!(
                delivery.state,
                DeliveryState::Pending | DeliveryState::InTurn
            )
        }) {
            return false;
        }
    }
    for member in active() {
        if turn_runs(core, &member.id).await {
            return false;
        }
    }
    true
}

/// One line for each member of the room. A failed wait prints it.
async fn describe_members(core: &Core, room: &RoomId) -> String {
    let snapshot = get_room_with(core, room.clone()).await.unwrap();
    snapshot
        .members
        .iter()
        .map(|member| {
            format!(
                "{}: state {:?}, error {:?}, hold {:?}, pending {}, queued {:?}, removed {}",
                member.name,
                member.state,
                member.error,
                member.hold,
                member.pending_deliveries,
                member.queued,
                member.removed
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The open session row: its vendor ID, its origin and whether it is ready.
async fn open_session(core: &Core, member: &MemberId) -> Option<(SessionId, SessionOrigin, bool)> {
    let facts = core.store().supervisor().start_facts(member).await.unwrap();
    facts
        .open_session
        .map(|open| (open.vendor, open.origin, open.ready))
}

/// The room events of the store, oldest first.
async fn room_events(core: &Core, room: &RoomId) -> Vec<RoomEventView> {
    read_room_events_with(core, room.clone(), None, None, None)
        .await
        .unwrap()
}

async fn has_event(core: &Core, room: &RoomId, check: impl Fn(&RoomEventKind) -> bool) -> bool {
    room_events(core, room)
        .await
        .iter()
        .any(|view| check(&view.kind))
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

fn compacts(fake: &FakeControl, member: &MemberId) -> Vec<Option<String>> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Compact(keep) => Some(keep),
            _ => None,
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

fn count(calls: &[FakeCall], call: &FakeCall) -> usize {
    calls.iter().filter(|other| *other == call).count()
}

fn index_of(calls: &[FakeCall], check: impl Fn(&FakeCall) -> bool) -> usize {
    calls
        .iter()
        .position(check)
        .unwrap_or_else(|| panic!("no such call in {calls:?}"))
}

/// The open row of the request `permission` of the driver.
async fn row_of(core: &Core, permission: &str) -> ApprovalId {
    core.store()
        .open_approvals()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.permission_id == PermissionId::from(permission))
        .unwrap_or_else(|| panic!("no open row for {permission}"))
        .id
}

/// The states of a row in the `approval://changed` events of a sink.
fn changes(sink: &Sink, approval: &ApprovalId) -> Vec<ApprovalState> {
    sink.events()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::ApprovalChanged(view) if view.id == *approval => Some(view.state),
            _ => None,
        })
        .collect()
}

/// The `(decision, by)` of each `permission` row of the transcript.
async fn permission_rows(core: &Core, member: &MemberId) -> Vec<(String, String)> {
    core.store()
        .transcript(member, None, 50)
        .await
        .unwrap()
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

/// The marker of a turn input: the hex of `[marker <hex>]` on its first line.
fn marker_of(text: &str) -> String {
    let rest = text
        .strip_prefix("[marker ")
        .unwrap_or_else(|| panic!("no marker at the start of the turn input:\n{text}"));
    rest[..rest.find(']').unwrap()].to_owned()
}

/// The text between the lines `<<<M name>>>` and `<<<M end name>>>`.
fn block<'a>(text: &'a str, name: &str) -> &'a str {
    let marker = marker_of(text);
    let open = format!("<<<{marker} {name}>>>\n");
    let close = format!("\n<<<{marker} end {name}>>>");
    let start = text
        .find(&open)
        .unwrap_or_else(|| panic!("no {name} block in:\n{text}"))
        + open.len();
    let end = text[start..]
        .find(&close)
        .unwrap_or_else(|| panic!("no end of the {name} block in:\n{text}"));
    &text[start..start + end]
}

/// A read connection to the database of the core, for the checks that no
/// command gives.
async fn database(data: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .read_only(true)
        .connect()
        .await
        .unwrap()
}

// ---------------------------------------------------------------------------
// The scenario
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m3_sessions_approvals_context_edit_and_stop_with_the_fake_provider() {
    let h = Harness::new();
    let mut core = h.start().await;

    let (other, mut other_ids) = create_room(
        &core,
        OTHER,
        &h.repo,
        vec![agent(O1, PermissionPreset::EditWorktree)],
    )
    .await;
    let main_agents = vec![
        NewAgent {
            is_moderator: true,
            ..agent(LEAD, PermissionPreset::EditWorktree)
        },
        agent(A, PermissionPreset::Ask),
        agent(B, PermissionPreset::EditWorktree),
        agent(C, PermissionPreset::FullAuto),
        NewAgent {
            context_policy: Some(ContextPolicy::Manual),
            ..agent(MANUAL, PermissionPreset::EditWorktree)
        },
        agent(E, PermissionPreset::EditWorktree),
        agent(F, PermissionPreset::EditWorktree),
        agent(NK, PermissionPreset::EditWorktree),
        agent(NC, PermissionPreset::EditWorktree),
    ];
    let (main, mut ids) = create_room(&core, MAIN, &h.repo, main_agents).await;
    h.wait_at_rest(&core, &main).await;
    h.wait_at_rest(&core, &other).await;

    // The presets of the agent form reach the driver (section 7.1), and the
    // policies have their defaults (section 8.7).
    for (name, preset) in [
        (A, PermissionPreset::Ask),
        (B, PermissionPreset::EditWorktree),
        (C, PermissionPreset::FullAuto),
    ] {
        let launch = h.control(name).launches(&ids[name]).pop().unwrap();
        assert_eq!(launch.permission_preset, preset, "{name}");
    }
    let lead_view = member(&core, &main, LEAD).await;
    assert_eq!(lead_view.context_policy, ContextPolicy::Restart);
    let b_view = member(&core, &main, B).await;
    assert_eq!(
        (b_view.context_policy, b_view.compact_threshold),
        (ContextPolicy::Compact, 75)
    );
    assert_eq!(
        member(&core, &main, MANUAL).await.context_policy,
        ContextPolicy::Manual
    );
    // Only the M3 migration writes `FullAutoNotice` (decision 8): a new
    // agent on Full auto gets none.
    assert!(
        !has_event(&core, &main, |kind| matches!(
            kind,
            RoomEventKind::FullAutoNotice { .. }
        ))
        .await
    );

    // -----------------------------------------------------------------
    // Part 1: adopt (step 1).
    // -----------------------------------------------------------------
    let (o1_vendor, ..) = open_session(&core, &other_ids[O1]).await.unwrap();
    let describe = |id: &str| FakeStep::Describe(Ok(summary(id, "the earlier work", &h.repo, 2)));
    h.main().script(
        &sessions_member(),
        FakeScript {
            calls: vec![
                FakeStep::Sessions(vec![
                    summary(o1_vendor.as_str(), "the work of o1", &h.repo, 3),
                    summary(V_ADOPT, "the earlier work", &h.repo, 2),
                    summary(V_FREE, "another session", &h.repo, 1),
                ]),
                // One describe for each adopt below, in order.
                describe(V_ADOPT),
                describe(V_ADOPT),
                describe(V_ADOPT),
                describe(V_FREE),
                describe(V_FREE),
                describe(V_FREE),
                describe(V_FREE),
                describe(V_FREE),
            ],
            ..FakeScript::default()
        },
    );
    let repo_text = h.repo_text();

    // The list leaves out the session of the agent of the other room.
    let listed: HashSet<SessionId> =
        list_sessions_with(&core, main.clone(), ProviderId::from(P_MAIN))
            .await
            .unwrap()
            .into_iter()
            .map(|option| option.id)
            .collect();
    assert_eq!(
        listed,
        HashSet::from([SessionId::from(V_ADOPT), SessionId::from(V_FREE)])
    );

    // The adopt: the resume fails, and no session row exists.
    let adopter = add_member_with(
        &core,
        main.clone(),
        adopting(ADOPTER, V_ADOPT, &repo_text, true),
    )
    .await
    .unwrap();
    assert!(adopter.adopted);
    assert_eq!(adopter.worktree_path, None);
    let adopter = adopter.id;
    ids.insert(ADOPTER.to_owned(), adopter.clone());
    h.wait_state(&core, &main, ADOPTER, MemberState::Error)
        .await;
    let facts = core
        .store()
        .supervisor()
        .start_facts(&adopter)
        .await
        .unwrap();
    assert_eq!(facts.open_session, None);
    assert_eq!(
        facts.adopt,
        Some(SessionId::from(V_ADOPT)),
        "no session row of the adopter"
    );
    let calls = h.main().calls(&adopter);
    assert_eq!(
        calls.first(),
        Some(&FakeCall::Resume(SessionId::from(V_ADOPT)))
    );
    assert!(!calls.contains(&FakeCall::Start), "{calls:?}");

    // A second adopt of the ID: the `adopt_session` check, in the other room
    // and in the same room.
    let in_use = HubError::SessionInUse.to_string();
    for (room, name) in [(&other, "dup-other"), (&main, "dup-main")] {
        let refused = add_member_with(
            &core,
            room.clone(),
            adopting(name, V_ADOPT, &repo_text, true),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (refused.kind, refused.message.as_str()),
            (ErrorKind::Invalid, in_use.as_str()),
            "{name}"
        );
    }
    // The user must confirm that the terminal is closed.
    let refused = add_member_with(
        &core,
        main.clone(),
        adopting("unconfirmed", V_FREE, &repo_text, false),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid);
    assert!(
        refused.message.contains("closed in the terminal"),
        "{refused:?}"
    );

    // A removed member with no session row frees the ID (`one_adopter` has
    // only active members). A removed member with a session row does not
    // (D9: a session that the app knows stays known).
    let temp = add_member_with(
        &core,
        other.clone(),
        adopting(TEMP, V_FREE, &repo_text, true),
    )
    .await
    .unwrap()
    .id;
    h.wait_state(&core, &other, TEMP, MemberState::Error).await;
    let refused = add_member_with(
        &core,
        main.clone(),
        adopting("temp-dup", V_FREE, &repo_text, true),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.message, in_use);
    remove_member_with(&core, temp.clone()).await.unwrap();
    let free2 = add_member_with(
        &core,
        other.clone(),
        adopting(FREE2, V_FREE, &repo_text, true),
    )
    .await
    .unwrap()
    .id;
    other_ids.insert(FREE2.to_owned(), free2.clone());
    h.until("free2 adopted the freed session", async || {
        open_session(&core, &free2).await
            == Some((SessionId::from(V_FREE), SessionOrigin::Adopted, true))
    })
    .await;
    h.wait_state(&core, &other, FREE2, MemberState::Idle).await;
    remove_member_with(&core, free2.clone()).await.unwrap();
    h.until("the session row of free2 ends", async || {
        open_session(&core, &free2).await.is_none()
    })
    .await;
    let refused = add_member_with(
        &core,
        other.clone(),
        adopting("free3", V_FREE, &repo_text, true),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.message, in_use);

    // Retry: the fake gets `resume` with the ID and no `start`. The row is
    // `adopted` at once, and not ready while the adoption turn runs.
    retry_member_with(&core, adopter.clone()).await.unwrap();
    h.until("the adoption turn runs", async || {
        prompts(h.main(), &adopter)
            .iter()
            .any(|text| text.contains(ADOPT_TEXT))
            && open_session(&core, &adopter).await
                == Some((SessionId::from(V_ADOPT), SessionOrigin::Adopted, false))
    })
    .await;
    let calls = h.main().calls(&adopter);
    assert_eq!(
        count(&calls, &FakeCall::Resume(SessionId::from(V_ADOPT))),
        2
    );
    assert!(!calls.contains(&FakeCall::Start), "{calls:?}");

    // A crash in the adoption turn: the next start resumes the session and
    // sends the adoption turn again (section 6.5; PRD 8.2 step 3).
    core = h.crash(core).await;
    h.until("the adopted row is ready", async || {
        open_session(&core, &adopter).await
            == Some((SessionId::from(V_ADOPT), SessionOrigin::Adopted, true))
    })
    .await;
    let calls = h.main().calls(&adopter);
    assert_eq!(
        count(&calls, &FakeCall::Resume(SessionId::from(V_ADOPT))),
        3
    );
    assert!(!calls.contains(&FakeCall::Start), "{calls:?}");
    let adoption_turns: Vec<String> = prompts(h.main(), &adopter)
        .into_iter()
        .filter(|text| text.contains(ADOPT_TEXT))
        .collect();
    assert_eq!(adoption_turns.len(), 2);
    // The instruction text (the card, the brief and the prompt) is between
    // the `instructions` lines.
    let instructions = block(&adoption_turns[1], "instructions");
    assert!(
        instructions.contains(&format!("You are \"{ADOPTER}\"")),
        "{instructions}"
    );
    assert!(
        instructions.contains("The brief of main."),
        "{instructions}"
    );
    assert!(instructions.contains(&prompt_of(ADOPTER)), "{instructions}");
    assert_eq!(h.main().launches(&adopter).last().unwrap().cwd, h.repo);
    assert!(
        has_event(&core, &main, |kind| *kind
            == RoomEventKind::MemberJoined {
                member: adopter.clone(),
                catch_up: CatchUpKind::None,
                adopted: true,
            })
        .await
    );

    // The human asks a question, and the agent answers from its script.
    post(&core, &main, ADOPTER, ADOPT_QUESTION).await;
    h.until("the answer of the adopter", async || {
        read_messages_with(&core, main.clone(), Some(0), None)
            .await
            .unwrap()
            .iter()
            .any(|message| message.from == adopter && message.body == ADOPT_ANSWER)
    })
    .await;
    h.wait_at_rest(&core, &main).await;
    h.wait_at_rest(&core, &other).await;

    // -----------------------------------------------------------------
    // Part 2: Start fresh from `error` (section 9.4).
    // -----------------------------------------------------------------
    let f = ids[F].clone();
    // The first delivery turn reports a meter, the second one exits, and
    // the automatic resume fails.
    h.main().script(
        &f,
        FakeScript {
            turns: vec![
                turn(vec![usage(40, Some(100))]),
                turn(vec![FakeStep::Exit(Some(1))]),
            ],
            resumes: vec![FakeResume::Fail],
            ..FakeScript::default()
        },
    );
    h.delivery_turn(&core, &main, F, &f, "f: measure the context.")
        .await;
    h.until("the meter of f", async || {
        member(&core, &main, F)
            .await
            .context
            .is_some_and(|context| context.tokens == 40)
    })
    .await;
    let (old_f, ..) = open_session(&core, &f).await.unwrap();
    let lost = post(&core, &main, F, "f: the lost task body").await;
    h.wait_state(&core, &main, F, MemberState::Error).await;
    start_fresh_with(&core, f.clone()).await.unwrap();
    h.wait_done(&core, &main, lost, &f).await;
    h.until("the new row of f is ready", async || {
        matches!(
            open_session(&core, &f).await,
            Some((vendor, SessionOrigin::Restarted, true)) if vendor != old_f
        )
    })
    .await;
    h.wait_state(&core, &main, F, MemberState::Idle).await;
    // The meter of the old session is gone (section 8.2, "A new session").
    assert_eq!(member(&core, &main, F).await.context, None);
    let all = prompts(h.main(), &f);
    let at = all
        .iter()
        .position(|text| text.contains(START_FRESH_TEXT))
        .expect("the Start fresh first turn");
    // M5 (`docs/design-m5.md`, section 7.4): the catch-up of Start fresh
    // leaves out a message that is also a `pending` delivery of the reader.
    // The lost task comes only as the delivery of the next turn.
    let fresh = &all[at];
    assert!(!fresh.contains("f: the lost task body"), "{fresh}");
    let next = all
        .get(at + 1)
        .expect("the delivery turn after Start fresh");
    assert!(next.contains("f: the lost task body"), "{next}");
    assert!(next.contains(&format!("#{lost} from \"human\"")), "{next}");
    assert!(
        has_event(&core, &main, |kind| matches!(
            kind,
            RoomEventKind::Restarted { member, reason: RestartReason::StartFresh, .. }
                if *member == f
        ))
        .await
    );
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 3: approvals block only their own agent (step 2).
    // -----------------------------------------------------------------
    let (a, b, c) = (ids[A].clone(), ids[B].clone(), ids[C].clone());
    let task = post(&core, &main, A, "a: run the tests.").await;
    h.wait_state(&core, &main, A, MemberState::NeedsApproval)
        .await;
    let open = h.wait_open(&core, 1).await;
    let first = open[0].clone();
    assert_eq!(first.member_id, a);
    assert_eq!(first.member_name.as_deref(), Some(A));
    assert_eq!(first.room_name.as_deref(), Some(MAIN));
    assert_eq!(first.room_id, main);
    assert_eq!(first.tool, "Bash");
    assert_eq!(first.input, json!({ "command": TESTS }).to_string());
    assert_eq!(first.cwd.as_deref(), Some(repo_text.as_str()));
    assert_eq!(first.state, ApprovalState::Open);
    h.until("the room counts one request", async || {
        get_room_with(&core, main.clone())
            .await
            .unwrap()
            .room
            .needs_approval
            == 1
    })
    .await;
    assert_eq!(changes(&h.sink(), &first.id), vec![ApprovalState::Open]);

    // `b` and `c` each complete a delivery turn while `a` waits.
    let for_b = post(&core, &main, B, "b: check the totals.").await;
    let for_c = post(&core, &main, C, "c: check the dates.").await;
    h.until("the turns of b and c run", async || {
        turn_runs(&core, &b).await && turn_runs(&core, &c).await
    })
    .await;
    h.main().release("b-step2");
    h.main().release("c-step2");
    h.wait_done(&core, &main, for_b, &b).await;
    h.wait_done(&core, &main, for_c, &c).await;
    assert_eq!(
        member(&core, &main, A).await.state,
        MemberState::NeedsApproval
    );
    assert_eq!(
        delivery(&core, &main, task, &a).await,
        Some((DeliveryState::InTurn, 0))
    );

    // Always allow: `a` goes on, and the rule is a stored row.
    answer_approval_with(
        &core,
        first.id.clone(),
        ApprovalAnswer::AlwaysAllow {
            choice: "exact".to_owned(),
        },
    )
    .await
    .unwrap();
    h.wait_done(&core, &main, task, &a).await;
    let rule = core.store().approval(&first.id).await.unwrap().unwrap();
    assert_eq!((rule.state, rule.remember), (ApprovalState::Allowed, true));
    let rules = list_approval_rules_with(&core, a.clone()).await.unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, first.id);
    h.until("the room counts no request", async || {
        get_room_with(&core, main.clone())
            .await
            .unwrap()
            .room
            .needs_approval
            == 0
    })
    .await;

    // The rule answers the same action with no row; another action gets a
    // row. Deny with a reason: the fake gets the reason.
    let second = post(&core, &main, A, "a: run the tests and publish.").await;
    let open = h.wait_open(&core, 1).await;
    assert_eq!(open[0].id, row_of(&core, "p3").await);
    assert_eq!(open[0].input, json!({ "command": PUBLISH }).to_string());
    assert!(answers(h.main(), &a).contains(&(PermissionId::from("p2"), Decision::Allow)));
    answer_approval_with(
        &core,
        open[0].id.clone(),
        ApprovalAnswer::Deny {
            reason: Some(DENY_REASON.to_owned()),
        },
    )
    .await
    .unwrap();
    h.wait_done(&core, &main, second, &a).await;
    assert_eq!(
        answers(h.main(), &a).last(),
        Some(&(
            PermissionId::from("p3"),
            Decision::Deny {
                reason: Some(DENY_REASON.to_owned())
            }
        ))
    );
    let denied = core.store().approval(&open[0].id).await.unwrap().unwrap();
    assert_eq!(denied.state, ApprovalState::Denied);
    assert_eq!(denied.reason.as_deref(), Some(DENY_REASON));
    let transcript = permission_rows(&core, &a).await;
    assert!(
        transcript.contains(&("allowed".to_owned(), "rule".to_owned())),
        "{transcript:?}"
    );
    // `approval://changed` for each answer. The request that the rule
    // allowed has no row and no event.
    let denied_id = open[0].id.clone();
    h.until("the answer events of p1 and p3", async || {
        changes(&h.sink(), &first.id) == vec![ApprovalState::Open, ApprovalState::Allowed]
            && changes(&h.sink(), &denied_id) == vec![ApprovalState::Open, ApprovalState::Denied]
    })
    .await;
    let mut rows_of_a: Vec<ApprovalId> = Vec::new();
    for event in h.sink().events() {
        if let UiEvent::ApprovalChanged(view) = event
            && view.member_id == a
            && !rows_of_a.contains(&view.id)
        {
            rows_of_a.push(view.id);
        }
    }
    assert_eq!(rows_of_a, vec![first.id.clone(), denied_id.clone()]);
    {
        let mut db = database(&h.data).await;
        let (rows,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM approvals WHERE permission_id = 'p2'")
                .fetch_one(&mut db)
                .await
                .unwrap();
        assert_eq!(rows, 0, "no row for the request that the rule allowed");
    }

    // A revoke ends the rule. The revoke reaches the actor with no reply
    // (accepted on 11 December 2026, #293); Stop turn goes through the same
    // inbox after it and has a reply, so its `NotRunning` tells that the
    // machine has the new rules.
    revoke_approval_rule_with(&core, first.id.clone())
        .await
        .unwrap();
    assert!(
        list_approval_rules_with(&core, a.clone())
            .await
            .unwrap()
            .is_empty()
    );
    let barrier = stop_turn_with(&core, a.clone()).await.unwrap_err();
    assert_eq!(barrier.kind, ErrorKind::Invalid);
    let third = post(&core, &main, A, "a: run the tests again.").await;
    let open = h.wait_open(&core, 1).await;
    assert_eq!(open[0].id, row_of(&core, "p4").await);
    answer_approval_with(&core, open[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    h.wait_done(&core, &main, third, &a).await;
    assert_eq!(
        answers(h.main(), &a).last(),
        Some(&(PermissionId::from("p4"), Decision::Allow))
    );

    // Stop turn while a request waits: deny and stop, then the interrupt.
    // The delivery is `done` with no attempt (section 10.2).
    let fourth = post(&core, &main, A, "a: run the tests a fourth time.").await;
    let open = h.wait_open(&core, 1).await;
    let stopped = open[0].id.clone();
    stop_turn_with(&core, a.clone()).await.unwrap();
    h.wait_done(&core, &main, fourth, &a).await;
    h.wait_state(&core, &main, A, MemberState::Idle).await;
    assert_eq!(
        delivery(&core, &main, fourth, &a).await,
        Some((DeliveryState::Done, 0))
    );
    let calls = h.main().calls(&a);
    let deny_and_stop = index_of(&calls, |call| {
        *call == FakeCall::AnswerPermission(PermissionId::from("p5"), Decision::DenyAndStop)
    });
    assert!(
        calls[deny_and_stop..].contains(&FakeCall::Interrupt),
        "{calls:?}"
    );
    let row = core.store().approval(&stopped).await.unwrap().unwrap();
    assert_eq!(row.state, ApprovalState::Denied);
    assert_eq!(row.reason.as_deref(), Some(STOP_REASON));
    h.until("the denied event of p5", async || {
        changes(&h.sink(), &stopped) == vec![ApprovalState::Open, ApprovalState::Denied]
    })
    .await;
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 4: Edit of each field, together with a message (section 10.1).
    // -----------------------------------------------------------------
    let e = ids[E].clone();
    let e_view = member(&core, &main, E).await;
    let edited = AgentSettings {
        about: String::new(),
        role: E_ROLE.to_owned(),
        prompt: E_PROMPT.to_owned(),
        model: Some(FAKE_MODEL.to_owned()),
        effort: Some(Effort::Low),
        permission_preset: PermissionPreset::Ask,
        context_policy: ContextPolicy::Manual,
        compact_threshold: 60,
    };
    // A threshold out of the range is refused, and changes nothing.
    let e_preset = loaded_preset(&core, &e).await;
    let refused = edit_member_with(
        &core,
        e.clone(),
        AgentSettings {
            compact_threshold: 40,
            ..edited.clone()
        },
        e_preset,
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid);
    assert_eq!(member(&core, &main, E).await.role, e_view.role);

    // The Edit commits first: `join!` polls it first, and each command goes
    // to the hub at its first poll. The message follows at once.
    let before = h.main().calls(&e).len();
    let launches_e = h.main().launches(&e).len();
    let edit = async {
        let view = edit_member_with(&core, e.clone(), edited.clone(), e_preset)
            .await
            .unwrap();
        (view, h.main().calls(&e).len())
    };
    let message = post(&core, &main, E, "e: review the parser.");
    let ((view, returned_at), e_task) = tokio::join!(edit, message);
    assert_eq!(view.role, E_ROLE);
    assert_eq!(view.model.as_deref(), Some(FAKE_MODEL));
    assert_eq!(view.effort, Some(Effort::Low));
    assert_eq!(view.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(view.context_policy, ContextPolicy::Manual);
    assert_eq!(view.compact_threshold, 60);
    h.wait_done(&core, &main, e_task, &e).await;
    h.wait_state(&core, &main, E, MemberState::Idle).await;
    let calls = h.main().calls(&e);
    let set_model = index_of(&calls, |call| {
        *call == FakeCall::SetModel(Some(FAKE_MODEL.to_owned()), Some(Effort::Low))
    });
    let set_preset = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(PermissionPreset::Ask)
    });
    let task_prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("e: review the parser.")),
    );
    assert!(
        set_model < task_prompt && set_preset < task_prompt,
        "{:?}",
        &calls[before..]
    );
    // No prompt after the Edit returned has the old settings.
    for (index, call) in calls.iter().enumerate().skip(returned_at) {
        if matches!(call, FakeCall::Prompt(_)) {
            assert!(index > set_preset, "{:?}", &calls[before..]);
        }
    }
    // No new process: the model and the preset apply live.
    assert_eq!(h.main().launches(&e).len(), launches_e);
    // The role and the prompt reach the agent in the `[you]` block.
    let FakeCall::Prompt(text) = &calls[task_prompt] else {
        unreachable!()
    };
    assert!(
        text.contains(&format!(
            "[you] The human changed your role or your instructions. Your role is now \
             \"{E_ROLE}\"."
        )),
        "{text}"
    );
    assert_eq!(block(text, "you"), E_PROMPT);
    assert!(
        has_event(&core, &main, |kind| *kind
            == RoomEventKind::MemberEdited { member: e.clone() })
        .await
    );
    // The other order: the message commits first, then the Edit (the model
    // and the effort back to the defaults of the CLI, and a new preset). The
    // hub can answer the claim of that message before the Edit, so its turn
    // can start with the old values after the Edit returned (design-m3
    // 10.1, the window that the owner accepted). A message that the human
    // posts after the Edit returned runs after the apply step. The first
    // turn reached 80 % with the policy `manual`: no threshold request, so
    // no compaction comes.
    let back = AgentSettings {
        model: None,
        effort: None,
        permission_preset: PermissionPreset::EditWorktree,
        ..edited.clone()
    };
    let before = h.main().calls(&e).len();
    let e_task = post(&core, &main, E, "e: review the tests.").await;
    let e_preset = loaded_preset(&core, &e).await;
    edit_member_with(&core, e.clone(), back, e_preset)
        .await
        .unwrap();
    let after_edit = post(&core, &main, E, "e: review the docs.").await;
    h.wait_done(&core, &main, e_task, &e).await;
    h.wait_done(&core, &main, after_edit, &e).await;
    h.wait_state(&core, &main, E, MemberState::Idle).await;
    let calls = h.main().calls(&e);
    let default_model = before
        + index_of(&calls[before..], |call| {
            *call == FakeCall::SetModel(None, None)
        });
    let set_preset = before
        + index_of(&calls[before..], |call| {
            *call == FakeCall::SetPermissionPreset(PermissionPreset::EditWorktree)
        });
    let docs_prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("e: review the docs.")),
    );
    assert!(
        default_model < docs_prompt && set_preset < docs_prompt,
        "{:?}",
        &calls[before..]
    );
    let text = prompts(h.main(), &e)
        .into_iter()
        .rfind(|text| text.contains("e: review the tests."))
        .unwrap();
    assert!(!text.contains("[you]"), "{text}");
    assert!(compacts(h.main(), &e).is_empty());
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 5: compaction (step 3; sections 8.2 to 8.5).
    // -----------------------------------------------------------------
    // A new brief; the role of `e` changed the roster after the card of `b`.
    update_room_with(
        &core,
        main.clone(),
        RoomPatch {
            brief: Some(NEW_BRIEF.to_owned()),
            settings: None,
        },
    )
    .await
    .unwrap();
    let (_, text) = h
        .delivery_turn(&core, &main, B, &b, "b: read the new plan.")
        .await;
    assert!(text.contains("\n[members] "), "{text}");
    assert_eq!(block(&text, "brief"), NEW_BRIEF);
    // The turn reached 80 % of the window (threshold 75): `b` compacts
    // before its next claim, and the next `Usage` measures it.
    let measured = RoomEventKind::Compacted {
        member: b.clone(),
        cause: CompactionCause::Requested,
        trigger: Some(ContextTrigger::Threshold),
        before_tokens: Some(80),
        after_tokens: Some(30),
    };
    h.until("the threshold compaction of b is measured", async || {
        has_event(&core, &main, |kind| *kind == measured).await
    })
    .await;
    assert_eq!(compacts(h.main(), &b), vec![Some(KEEP_LINE.to_owned())]);
    // `room://event` came two times for the event, with the same ID. The
    // hub emits after its commit: wait on the sink, not on the store.
    let views = || -> Vec<RoomEventView> {
        h.sink()
            .events()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::RoomEvent(view)
                    if matches!(&view.kind, RoomEventKind::Compacted { member, .. } if *member == b) =>
                {
                    Some(view)
                }
                _ => None,
            })
            .collect()
    };
    h.until(
        "the second room://event of the compaction of b",
        async || views().len() >= 2,
    )
    .await;
    let views = views();
    assert_eq!(views.len(), 2, "{views:?}");
    assert_eq!(views[0].id, views[1].id);
    assert!(matches!(
        views[0].kind,
        RoomEventKind::Compacted {
            after_tokens: None,
            ..
        }
    ));
    assert_eq!(views[1].kind, measured);
    h.wait_state(&core, &main, B, MemberState::Idle).await;
    // The next turn input of `b` holds the roster line and the brief block
    // again (section 8.5).
    let (_, text) = h
        .delivery_turn(&core, &main, B, &b, "b: go on with the plan.")
        .await;
    assert!(text.contains("\n[members] "), "{text}");
    assert_eq!(block(&text, "brief"), NEW_BRIEF);
    let (_, text) = h
        .delivery_turn(&core, &main, B, &b, "b: and go on again.")
        .await;
    assert!(!text.contains("[members]"), "{text}");
    // The card is in the instructions of each start and resume of `b`.
    let launches = h.control(B).launches(&b);
    assert!(launches.len() >= 2, "a start and a resume after the crash");
    for launch in &launches {
        assert!(
            launch.instructions.contains(&format!("You are \"{B}\"")),
            "{}",
            launch.instructions
        );
        assert!(launch.instructions.contains(&prompt_of(B)));
    }

    // Compact with no `compact_keep`: the driver gets no keep text, and the
    // next delivery turn has the `[keep]` block.
    let nk = ids[NK].clone();
    compact_member_with(&core, nk.clone(), Some(NK_KEEP.to_owned()))
        .await
        .unwrap();
    h.until("the compaction of nk", async || {
        has_event(&core, &main, |kind| {
            matches!(kind, RoomEventKind::Compacted {
                member,
                trigger: Some(ContextTrigger::Human),
                ..
            } if *member == nk)
        })
        .await
    })
    .await;
    assert_eq!(compacts(h.fake(P_NO_KEEP), &nk), vec![None]);
    h.wait_state(&core, &main, NK, MemberState::Idle).await;
    let (_, text) = h.delivery_turn(&core, &main, NK, &nk, "nk: go on.").await;
    assert!(
        text.contains("[keep] Before your context was compacted"),
        "{text}"
    );
    assert_eq!(block(&text, "keep"), NK_KEEP);
    let (_, text) = h
        .delivery_turn(&core, &main, NK, &nk, "nk: go on again.")
        .await;
    assert!(!text.contains("[keep]"), "{text}");

    // Compact with no `compact`: a restart with handoff (section 8.2).
    let nc = ids[NC].clone();
    let (old_nc, ..) = open_session(&core, &nc).await.unwrap();
    compact_member_with(&core, nc.clone(), Some("x".to_owned()))
        .await
        .unwrap();
    h.until("the restart of nc", async || {
        has_event(&core, &main, |kind| {
            *kind
                == RoomEventKind::Restarted {
                    member: nc.clone(),
                    reason: RestartReason::Handoff,
                    trigger: Some(ContextTrigger::Human),
                }
        })
        .await
    })
    .await;
    h.until("the new row of nc is ready", async || {
        matches!(
            open_session(&core, &nc).await,
            Some((vendor, SessionOrigin::Restarted, true)) if vendor != old_nc
        )
    })
    .await;
    assert!(compacts(h.fake(P_NO_COMPACT), &nc).is_empty());
    let first_turn = prompts(h.fake(P_NO_COMPACT), &nc)
        .into_iter()
        .find(|text| text.contains(HANDOFF_FIRST))
        .expect("the handoff first turn of nc");
    assert_eq!(block(&first_turn, "note"), NC_NOTE);
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 6: restart with handoff of the moderator (step 4; section 8.6).
    // -----------------------------------------------------------------
    let lead = ids[LEAD].clone();
    let (old_lead, ..) = open_session(&core, &lead).await.unwrap();
    let lead_task = post(&core, &main, LEAD, "lead: free some context.").await;
    h.wait_done(&core, &main, lead_task, &lead).await;
    // The tool results (#459, section 6.5): `compact` works on the policy
    // `manual`, and the restart of the moderator itself waits for the end
    // of its turn.
    let results: Vec<_> = h
        .bus
        .calls()
        .into_iter()
        .filter(|(_, tool, _)| tool == "compact" || tool == "restart")
        .map(|(_, _, outcome)| outcome)
        .collect();
    assert_eq!(
        results
            .iter()
            .map(|outcome| outcome.as_ref().unwrap().clone())
            .collect::<Vec<_>>(),
        vec![
            json!({ "member": MANUAL, "action": "compact", "status": "queued" }),
            json!({ "member": LEAD, "action": "restart", "status": "queued" }),
        ]
    );
    let manual = ids[MANUAL].clone();
    h.until("the compaction of manual", async || {
        has_event(&core, &main, |kind| {
            matches!(kind, RoomEventKind::Compacted {
                member,
                trigger: Some(ContextTrigger::Moderator),
                ..
            } if *member == manual)
        })
        .await
    })
    .await;
    assert_eq!(
        compacts(h.main(), &manual),
        vec![Some(KEEP_LINE.to_owned())]
    );
    // After its turn: the handoff request turn, the note in the old row, and
    // the start of the new session, which never returns.
    h.until("the note of lead is written", async || {
        let facts = core.store().supervisor().start_facts(&lead).await.unwrap();
        facts.open_session.is_none() && facts.handoff_note.as_deref() == Some(LEAD_NOTE)
    })
    .await;
    h.until("the new start of lead runs", async || {
        count(&h.main().calls(&lead), &FakeCall::Start) == 2
    })
    .await;
    h.until("the room event Restarted of lead", async || {
        has_event(&core, &main, |kind| {
            *kind
                == RoomEventKind::Restarted {
                    member: lead.clone(),
                    reason: RestartReason::Handoff,
                    trigger: Some(ContextTrigger::Moderator),
                }
        })
        .await
    })
    .await;
    assert!(
        prompts(h.main(), &lead)
            .iter()
            .any(|text| text.starts_with(HANDOFF_REQUEST))
    );
    // The timeline rows of the two tools (section 6.7).
    for (member, action) in [
        (&manual, ControlKind::Compact),
        (&lead, ControlKind::Restart),
    ] {
        assert!(
            has_event(&core, &main, |kind| {
                *kind
                    == RoomEventKind::ModeratorControl {
                        member: member.clone(),
                        by: lead.clone(),
                        action,
                        keep: false,
                    }
            })
            .await,
            "{action:?}"
        );
    }
    let since = core.store().last_done_seq(&lead).await.unwrap();
    assert_eq!(since, Some(lead_task));

    // A crash between the note and the first turn of the new session: the
    // next start runs the handoff first turn with the note.
    assert!(
        !prompts(h.main(), &lead)
            .iter()
            .any(|text| text.contains(HANDOFF_FIRST)),
        "no handoff first turn before the crash"
    );
    let at_crash = h.main().calls(&lead).len();
    core = h.crash(core).await;
    h.until("the new row of lead is ready", async || {
        matches!(
            open_session(&core, &lead).await,
            Some((vendor, SessionOrigin::Restarted, true)) if vendor != old_lead
        )
    })
    .await;
    let facts = core.store().supervisor().start_facts(&lead).await.unwrap();
    assert_eq!(facts.handoff_note, None);
    // The note survived the crash: the first start after it is a `start`
    // (no row is open), and its first prompt is the handoff first turn with
    // the note. With the note lost, that prompt is the plain first turn.
    // The `shutdown` of the old driver can come after the crash point: the
    // actor shuts a dropped driver down next to the new start.
    let after_crash: Vec<FakeCall> = h.main().calls(&lead)[at_crash..]
        .iter()
        .filter(|call| **call != FakeCall::Shutdown)
        .cloned()
        .collect();
    assert_eq!(
        after_crash.first(),
        Some(&FakeCall::Start),
        "{after_crash:?}"
    );
    let first_prompt = after_crash
        .iter()
        .find_map(|call| match call {
            FakeCall::Prompt(text) => Some(text.clone()),
            _ => None,
        })
        .expect("a prompt after the crash");
    assert!(first_prompt.contains(HANDOFF_FIRST), "{first_prompt}");
    assert_eq!(block(&first_prompt, "note"), LEAD_NOTE);
    let first_turn = prompts(h.main(), &lead)
        .into_iter()
        .rfind(|text| text.contains(HANDOFF_FIRST))
        .expect("the handoff first turn of lead");
    assert!(
        first_turn.contains(&format!(
            "Room messages up to #{lead_task} are in read_log."
        )),
        "{first_turn}"
    );
    assert_eq!(block(&first_turn, "note"), LEAD_NOTE);
    {
        let mut db = database(&h.data).await;
        let (note, ended): (Option<String>, Option<i64>) = sqlx::query_as(
            "SELECT handoff_note, ended_at FROM sessions WHERE vendor_session_id = ?",
        )
        .bind(old_lead.as_str())
        .fetch_one(&mut db)
        .await
        .unwrap();
        assert_eq!(note.as_deref(), Some(LEAD_NOTE));
        assert!(ended.is_some());
    }
    h.wait_at_rest(&core, &main).await;
    h.wait_at_rest(&core, &other).await;

    // -----------------------------------------------------------------
    // Part 7: Edit and stop (step 5; sections 10.1 and 10.2).
    // -----------------------------------------------------------------
    // The model of `c`: `set_model` before its next prompt, no new process.
    let launches_c = h.main().launches(&c).len();
    let c_view = member(&core, &main, C).await;
    edit_member_with(
        &core,
        c.clone(),
        AgentSettings {
            model: Some(FAKE_MODEL.to_owned()),
            ..settings_of(&c_view, &prompt_of(C))
        },
        loaded_preset(&core, &c).await,
    )
    .await
    .unwrap();
    h.delivery_turn(&core, &main, C, &c, "c: use the model.")
        .await;
    let calls = h.main().calls(&c);
    let set_model = index_of(&calls, |call| {
        *call == FakeCall::SetModel(Some(FAKE_MODEL.to_owned()), None)
    });
    let task_prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("c: use the model.")),
    );
    assert!(set_model < task_prompt, "{calls:?}");
    assert_eq!(h.main().launches(&c).len(), launches_c);

    // `b` to Full auto: the fake gives `RestartNeeded`, and the actor
    // resumes the same session with the new preset.
    let (vendor_b, ..) = open_session(&core, &b).await.unwrap();
    let launches_b = h.main().launches(&b).len();
    let b_view = member(&core, &main, B).await;
    edit_member_with(
        &core,
        b.clone(),
        AgentSettings {
            permission_preset: PermissionPreset::FullAuto,
            ..settings_of(&b_view, &prompt_of(B))
        },
        loaded_preset(&core, &b).await,
    )
    .await
    .unwrap();
    // The fake writes the launch after it records the call: wait for the
    // launch.
    h.until("b resumes with the new preset", async || {
        h.main().launches(&b).len() == launches_b + 1
    })
    .await;
    let launch = h.main().launches(&b).pop().unwrap();
    assert_eq!(launch.permission_preset, PermissionPreset::FullAuto);
    let calls = h.main().calls(&b);
    let applied = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(PermissionPreset::FullAuto)
    });
    assert_eq!(
        calls[applied..]
            .iter()
            .filter(|call| **call == FakeCall::Resume(vendor_b.clone()))
            .count(),
        1,
        "{calls:?}"
    );
    h.wait_state(&core, &main, B, MemberState::Idle).await;
    assert_eq!(
        open_session(&core, &b).await.map(|open| open.0),
        Some(vendor_b)
    );

    // Stop a running turn of `c`: `interrupt`, the delivery `done` with no
    // attempt, and `c` is `idle`.
    let long = post(&core, &main, C, "c: work for a long time.").await;
    h.until("the long turn of c runs", async || {
        prompts(h.main(), &c)
            .iter()
            .any(|text| text.contains("c: work for a long time."))
            && member(&core, &main, C).await.state == MemberState::Running
    })
    .await;
    h.until("Stop turn is accepted", async || {
        // The prompt call can still hold the driver: the stop stays asked,
        // and the human clicks again (section 10.2).
        let _ = stop_turn_with(&core, c.clone()).await;
        h.main().calls(&c).contains(&FakeCall::Interrupt)
            && delivery(&core, &main, long, &c).await.map(|d| d.0) == Some(DeliveryState::Done)
    })
    .await;
    h.wait_state(&core, &main, C, MemberState::Idle).await;
    assert_eq!(
        delivery(&core, &main, long, &c).await,
        Some((DeliveryState::Done, 0))
    );
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 8: a paused room (step 6; decision 12).
    // -----------------------------------------------------------------
    // A turn of `c` with no `Usage` runs at the pause.
    let before_pause = post(&core, &main, C, "c: the turn of the pause.").await;
    h.until("the pause turn of c runs", async || {
        turn_runs(&core, &c).await
            && delivery(&core, &main, before_pause, &c).await.map(|d| d.0)
                == Some(DeliveryState::InTurn)
    })
    .await;
    set_room_state_with(&core, main.clone(), RoomAction::Pause)
        .await
        .unwrap();
    h.main().release("c-pause");
    h.wait_done(&core, &main, before_pause, &c).await;
    let held_b = post(&core, &main, B, "b: a task while paused.").await;
    let held_c = post(&core, &main, C, "c: a task while paused.").await;
    h.wait_state(&core, &main, B, MemberState::Held).await;
    h.wait_state(&core, &main, C, MemberState::Held).await;
    assert_eq!(
        member(&core, &main, C).await.hold.map(|hold| hold.reason),
        Some(HoldReason::RoomPaused)
    );
    // A late `Usage` of the turn crosses the threshold of `c`: the request
    // is queued, and waits in `held`.
    assert!(
        h.main()
            .send_event(
                &c,
                DriverEvent::Usage {
                    context_tokens: 85,
                    context_window: Some(100),
                    input: 1,
                    output: 1,
                },
            )
            .await
    );
    h.until("the threshold request of c is queued", async || {
        member(&core, &main, C).await.queued == Some(QueuedContext::Compact)
    })
    .await;
    // Compact of the human runs in `held`.
    compact_member_with(&core, b.clone(), Some(B_KEEP.to_owned()))
        .await
        .unwrap();
    let human_keep = format!("{B_KEEP}\n{KEEP_LINE}");
    h.until("the compaction of b runs in held", async || {
        compacts(h.main(), &b).last() == Some(&Some(human_keep.clone()))
            && has_event(&core, &main, |kind| {
                matches!(kind, RoomEventKind::Compacted {
                    member,
                    trigger: Some(ContextTrigger::Human),
                    ..
                } if *member == b)
            })
            .await
    })
    .await;
    h.wait_state(&core, &main, B, MemberState::Held).await;
    let c_now = member(&core, &main, C).await;
    assert_eq!(
        (c_now.state, c_now.queued),
        (MemberState::Held, Some(QueuedContext::Compact))
    );
    assert!(compacts(h.main(), &c).is_empty());
    for (seq, id) in [(held_b, &b), (held_c, &c)] {
        assert_eq!(
            delivery(&core, &main, seq, id).await.map(|d| d.0),
            Some(DeliveryState::Pending)
        );
    }
    // Resume. A threshold request waits for `idle` (section 8.2), and a held
    // member claims with no step to `idle`: the held delivery runs first,
    // and the compaction runs at the end of that turn (design-m3 8.2). The
    // owner may change this order: then change the one assertion
    // `paused_prompt < compact` below.
    set_room_state_with(&core, main.clone(), RoomAction::Resume)
        .await
        .unwrap();
    h.wait_done(&core, &main, held_b, &b).await;
    h.wait_done(&core, &main, held_c, &c).await;
    h.until("the threshold compaction of c", async || {
        has_event(&core, &main, |kind| {
            matches!(kind, RoomEventKind::Compacted {
                member,
                trigger: Some(ContextTrigger::Threshold),
                ..
            } if *member == c)
        })
        .await
    })
    .await;
    assert_eq!(compacts(h.main(), &c), vec![Some(KEEP_LINE.to_owned())]);
    let calls = h.main().calls(&c);
    let compact = index_of(&calls, |call| matches!(call, FakeCall::Compact(_)));
    let paused_prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("c: a task while paused.")),
    );
    // The owner may change this order (design-m3 8.2).
    assert!(paused_prompt < compact, "{calls:?}");
    h.wait_at_rest(&core, &main).await;

    // -----------------------------------------------------------------
    // Part 9: a crash while `a` has an open request (step 7).
    // -----------------------------------------------------------------
    let last = post(&core, &main, A, "a: run the tests one more time.").await;
    let open = h.wait_open(&core, 1).await;
    let crashed = open[0].id.clone();
    h.wait_state(&core, &main, A, MemberState::NeedsApproval)
        .await;
    core = h.crash(core).await;
    eventually_or(
        &h.sink(),
        "the startup closes the request",
        async || changes(&h.sink(), &crashed) == vec![ApprovalState::Closed],
        async || {
            format!(
                "events {:?}, row {:?}, open {:?}",
                changes(&h.sink(), &crashed),
                core.store()
                    .approval(&crashed)
                    .await
                    .unwrap()
                    .map(|row| row.state),
                list_approvals_with(&core).await.unwrap().len()
            )
        },
    )
    .await;
    assert!(core.store().open_approvals().await.unwrap().is_empty());
    assert_eq!(
        core.store()
            .approval(&crashed)
            .await
            .unwrap()
            .unwrap()
            .state,
        ApprovalState::Closed
    );
    // The turn did not complete: the delivery runs again (one attempt for
    // the crash, PRD 7.4).
    h.wait_done(&core, &main, last, &a).await;
    assert_eq!(
        delivery(&core, &main, last, &a).await,
        Some((DeliveryState::Done, 1))
    );
    h.wait_at_rest(&core, &main).await;
    h.wait_at_rest(&core, &other).await;
    let snapshot = get_room_with(&core, main.clone()).await.unwrap();
    assert_eq!(snapshot.room.needs_approval, 0);
    assert!(
        snapshot
            .members
            .iter()
            .all(|member| member.state != MemberState::NeedsApproval)
    );

    // -----------------------------------------------------------------
    // Part 10: the invariants.
    // -----------------------------------------------------------------
    for room in [&main, &other] {
        let seqs: Vec<i64> = read_messages_with(&core, room.clone(), Some(0), None)
            .await
            .unwrap()
            .iter()
            .map(|message| message.seq)
            .collect();
        assert_eq!(
            seqs,
            (1..=seqs.len() as i64).collect::<Vec<_>>(),
            "seq has no gaps"
        );
    }
    let removed = [temp, free2];
    h.until("no removed member has an open session row", async || {
        let mut none = true;
        for id in &removed {
            none &= open_session(&core, id).await.is_none();
        }
        none
    })
    .await;
    {
        let mut db = database(&h.data).await;
        let open: Vec<(String, String)> = sqlx::query_as(
            "SELECT room_id, state FROM deliveries WHERE state NOT IN ('done', 'failed')",
        )
        .fetch_all(&mut db)
        .await
        .unwrap();
        assert_eq!(open, Vec::new(), "each delivery is done or failed");
        let doubled: Vec<(String, i64)> = sqlx::query_as(
            "SELECT member_id, COUNT(*) FROM sessions WHERE ended_at IS NULL \
             GROUP BY member_id HAVING COUNT(*) > 1",
        )
        .fetch_all(&mut db)
        .await
        .unwrap();
        assert_eq!(doubled, Vec::new(), "at most one open session row");
        let removed_open: Vec<(String,)> = sqlx::query_as(
            "SELECT s.member_id FROM sessions s JOIN members m ON m.id = s.member_id \
             WHERE m.removed_at IS NOT NULL AND s.ended_at IS NULL",
        )
        .fetch_all(&mut db)
        .await
        .unwrap();
        assert_eq!(removed_open, Vec::new());
    }
    assert!(list_approvals_with(&core).await.unwrap().is_empty());
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// Edit and a message committed just before it (section 10.1)
// ---------------------------------------------------------------------------

/// The rule of design-m3 10.1 as it holds (review of PR #303): a batch that
/// the hub gives out after the Edit committed starts with the new values.
/// The turn of a message that the hub gave out before the commit can still
/// start with the old values (the owner accepted this window). In each
/// round a message commits directly before the Edit, so that window is
/// open, and a second message comes after the Edit returned: its prompt
/// comes after the new preset, and the first message is delivered too.
///
/// The rounds post two messages each, more than the default turn limit of
/// an agent in one hour. The count of turns depends on the time: two
/// messages can go in one batch or in two turns. The room thus has no turn
/// limit, so that the guardrail never holds the agent (issue #456).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_after_an_edit_runs_with_the_new_preset() {
    let h = Harness::new();
    let core = h.start().await;
    let (room, ids) = create_room_with_settings(
        &core,
        "edit-window",
        &h.repo,
        vec![agent("w", PermissionPreset::EditWorktree)],
        RoomSettings {
            turns_per_agent_per_hour: None,
            ..RoomSettings::default()
        },
    )
    .await;
    h.wait_at_rest(&core, &room).await;
    let w = ids["w"].clone();
    for round in 0..16 {
        let preset = if round % 2 == 0 {
            PermissionPreset::Ask
        } else {
            PermissionPreset::EditWorktree
        };
        let view = member(&core, &room, "w").await;
        let before = h.main().calls(&w).len();
        let first = post(&core, &room, "w", &format!("w: before the edit {round}")).await;
        edit_member_with(
            &core,
            w.clone(),
            AgentSettings {
                permission_preset: preset,
                ..settings_of(&view, &prompt_of("w"))
            },
            loaded_preset(&core, &w).await,
        )
        .await
        .unwrap();
        let body = format!("w: after the edit {round}");
        let second = post(&core, &room, "w", &body).await;
        h.wait_done(&core, &room, first, &w).await;
        h.wait_done(&core, &room, second, &w).await;
        h.wait_state(&core, &room, "w", MemberState::Idle).await;
        let calls = h.main().calls(&w);
        let applied = before
            + index_of(&calls[before..], |call| {
                *call == FakeCall::SetPermissionPreset(preset)
            });
        let after = index_of(
            &calls,
            |call| matches!(call, FakeCall::Prompt(text) if text.contains(&body)),
        );
        assert!(
            applied < after,
            "round {round}: the message after the Edit came before the new preset: {:?}",
            &calls[before..]
        );
    }
    h.shut_down(&core).await;
}

// ---------------------------------------------------------------------------
// Decision 8: the one-time notice of an M1 or M2 agent on Full auto
// ---------------------------------------------------------------------------

/// An M2 database with an agent on Full auto: the M3 migration adds one
/// `FullAutoNotice` with the active agents on Full auto, the agent keeps its
/// preset, and a second start adds no second notice. An Edit changes the
/// preset.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_m2_agent_on_full_auto_gets_one_notice_and_keeps_its_preset() {
    let dir = tempfile::tempdir().unwrap();
    let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    write_m2_database(&data, &repo).await;

    let (provider, fake) = FakeProvider::new(P_MAIN);
    let start = async |sink: &Arc<Sink>| {
        let config = CoreConfig::new(
            "test",
            "0",
            &data,
            vec![provider.clone() as Arc<dyn DriverFactory>],
            sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(P_MAIN)]),
        );
        let core = Core::start_with(config).await.unwrap();
        fake.hold_core_token(core.weak_token());
        core
    };
    let room = RoomId::from("r-m2");
    let legacy = MemberId::from("m-legacy");
    let notices = async |core: &Core| -> Vec<RoomEventKind> {
        room_events(core, &room)
            .await
            .into_iter()
            .map(|view| view.kind)
            .filter(|kind| matches!(kind, RoomEventKind::FullAutoNotice { .. }))
            .collect()
    };

    let sink = Arc::new(Sink::default());
    let core = start(&sink).await;
    eventually(&sink, "the agents of the M2 room are idle", async || {
        let snapshot = get_room_with(&core, room.clone()).await.unwrap();
        snapshot
            .members
            .iter()
            .filter(|member| !member.removed && member.name != "human")
            .all(|member| member.state == MemberState::Idle)
    })
    .await;
    // One notice, with the active agent on Full auto only.
    assert_eq!(
        notices(&core).await,
        vec![RoomEventKind::FullAutoNotice {
            members: vec![legacy.clone()]
        }]
    );
    // The agent keeps Full auto and resumes its M2 session.
    let view = get_room_with(&core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.id == legacy)
        .unwrap();
    assert_eq!(view.permission_preset, Some(PermissionPreset::FullAuto));
    let launch = fake.launches(&legacy).pop().unwrap();
    assert_eq!(launch.permission_preset, PermissionPreset::FullAuto);
    assert_eq!(
        fake.calls(&legacy).first(),
        Some(&FakeCall::Resume(SessionId::from("vendor-legacy")))
    );
    let seq = post(&core, &room, "legacy", "legacy: a task after the update.").await;
    eventually(&sink, "the task of legacy is done", async || {
        delivery(&core, &room, seq, &legacy).await.map(|d| d.0) == Some(DeliveryState::Done)
    })
    .await;
    shut_down_one(&core, &fake).await;
    drop(core);

    // A second start adds no notice.
    let sink = Arc::new(Sink::default());
    let core = start(&sink).await;
    assert_eq!(notices(&core).await.len(), 1);
    // Edit changes the preset (the notice says "Use Edit to change it").
    let edited = edit_member_with(
        &core,
        legacy.clone(),
        AgentSettings {
            permission_preset: PermissionPreset::EditWorktree,
            ..settings_of(&view, "agent-prompt-of-legacy.")
        },
        loaded_preset(&core, &legacy).await,
    )
    .await
    .unwrap();
    assert_eq!(
        edited.permission_preset,
        Some(PermissionPreset::EditWorktree)
    );
    let seq = post(&core, &room, "legacy", "legacy: a task after the edit.").await;
    eventually(&sink, "the task after the edit is done", async || {
        delivery(&core, &room, seq, &legacy).await.map(|d| d.0) == Some(DeliveryState::Done)
    })
    .await;
    let calls = fake.calls(&legacy);
    let applied = index_of(&calls, |call| {
        *call == FakeCall::SetPermissionPreset(PermissionPreset::EditWorktree)
    });
    let prompt = index_of(
        &calls,
        |call| matches!(call, FakeCall::Prompt(text) if text.contains("legacy: a task after the edit.")),
    );
    assert!(applied < prompt, "{calls:?}");
    shut_down_one(&core, &fake).await;
}

async fn shut_down_one(core: &Core, fake: &FakeControl) {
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

/// Writes an M2 database: each migration before the M3 one, and the rows of
/// one running room as an M2 core wrote them. The agent `legacy` is on Full
/// auto with an open session, `edit` is on Edit in worktree, and `old` is a
/// removed agent on Full auto.
async fn write_m2_database(data: &Path, repo: &Path) {
    use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

    let m3 = MIGRATOR
        .iter()
        .find(|migration| migration.description.contains("m3 sessions"))
        .expect("the M3 migration")
        .version;
    let m2 = sqlx::migrate::Migrator::with_migrations(
        MIGRATOR
            .iter()
            .filter(|migration| migration.version < m3)
            .cloned()
            .collect(),
    );
    let options = SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    m2.run(&pool).await.unwrap();
    let repo = repo.to_string_lossy().into_owned();
    sqlx::query(
        "INSERT INTO rooms (id, name, brief, repo_path, state, settings_json, next_seq, created_at) \
         VALUES ('r-m2', 'legacy room', 'The brief of the legacy room.', ?, 'running', '{}', 1, 1)",
    )
    .bind(&repo)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO members (id, room_id, name, kind, role, state, status_json, joined_seq) \
         VALUES ('m-human', 'r-m2', 'human', 'human', '', 'idle', '{}', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (id, name, preset, removed) in [
        ("m-legacy", "legacy", "full_auto", None),
        ("m-edit", "edit", "edit_worktree", None),
        ("m-old", "old", "full_auto", Some(5_i64)),
    ] {
        sqlx::query(
            "INSERT INTO members (id, room_id, name, kind, role, provider, prompt, \
             permission_preset, cwd, state, status_json, joined_seq, removed_at) \
             VALUES (?, 'r-m2', ?, 'agent', 'the worker', ?, ?, ?, ?, 'idle', '{}', 0, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(P_MAIN)
        .bind(format!("agent-prompt-of-{name}."))
        .bind(preset)
        .bind(&repo)
        .bind(removed)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO sessions (id, member_id, vendor_session_id, origin, route, started_at) \
         VALUES ('s-legacy', 'm-legacy', 'vendor-legacy', 'started', 'subscription', 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
}
