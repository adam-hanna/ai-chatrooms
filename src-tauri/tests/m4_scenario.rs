//! The M4 scenario (issue #331; PRD 13, M4 "done when"; `docs/design-m4.md`,
//! sections 15.1 and 15.4).
//!
//! The test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the hub, the bus on loopback, the supervisor, the
//! provider service, the git runner of the worktrees and the notifier with a
//! recording stand-in desktop. The agents are `FakeProvider` agents of three
//! provider IDs: one with each capability, one with no `compact`, and one
//! whose `SessionReady` gives the API-key route. They call the bus over HTTP
//! with an MCP client (`HttpFakeBus`), with the bus URL of their
//! `LaunchConfig`, as a CLI does.
//!
//! The test drives the core only through the functions behind the Tauri
//! commands (and `SupervisorHandle::release_key_route`, the step of the
//! settings command of issue 3.2), and reads the events of a sink, the calls
//! of the fakes, the notices of the stand-in desktop and the rows of the
//! store. It has no sleep: each wait is for an event, a row or a notice, with
//! the time limit of `common::WAIT`, and the gates of `FakeControl` make
//! each interleaving exact. A crash is `Core::abort` and a new core on the
//! same data directory, with the same fakes and the same desktop. No test
//! runs a real CLI.
//!
//! The main test, with the steps of section 15.1:
//!
//! 1. **Defaults** (step 1): the defaults for new agents and new rooms fill
//!    the wizard input; a later change of the defaults changes no agent and
//!    no room that exists, and the next new room and agents take it.
//! 2. **Steer** (step 2): an urgent message into a running turn of a driver
//!    that takes it at once (one turn, both inputs `done`, the `steered`
//!    row), of a driver that holds it as its next turn, the same in a room
//!    that is paused during the turn, and Stop turn while the held steer did
//!    not start (cancelled, back to `pending`, the next turn takes it).
//! 3. **No steer in a step** (step 3): Compact of an agent with no `compact`
//!    (a restart with handoff); the urgent message waits for the next turn.
//! 4. **Notifications** (step 6): an approval request gives exactly one
//!    notice, with the room name and the agent name and no body.
//! 5. **Crash** in the middle, with the request open: the startup resets the
//!    `in_turn` delivery to `pending` (with an attempt) and closes the
//!    request; no notice comes again; the member on the API key gives no
//!    second `RouteChanged` and no second notice.
//! 6. **Export** (step 4): both formats with the stand-in save panel; the
//!    transcripts of step 2 with the `steered` row; no session ID, no bus
//!    token, no approval input.
//! 7. **Delete** (step 5): a running room refuses it; after the close no row
//!    of the room is left, its scratch folders are gone, its worktrees stay,
//!    its bus tokens are dead, `room://deleted` comes, and the second room
//!    still runs. After the shutdown no database file holds a text of the
//!    room.
//!
//! The second test is step 7 (the API-key route) with the knobs of the fake:
//! the scripted route of `SessionReady` and the scripted credential check,
//! through `release_key_route`. The third test is step 7 through the commands
//! of PR #349 and issue #357 (`set_api_key_fallback`,
//! `set_provider_settings`, "Check again").

mod common;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::bus_mcp::{BusEndpoints, MemberRef};
use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{
    answer_approval_with, compact_member_with, create_room_with, delete_room_with,
    export_room_with, get_agent_defaults_with, get_member_settings_with, get_room_defaults_with,
    get_room_with, list_approvals_with, list_models_with, list_providers_with, post_message_with,
    read_messages_with, read_transcript_with, retry_member_with, set_agent_defaults_with,
    set_api_key_fallback_with, set_notification_settings_with, set_provider_settings_with,
    set_room_defaults_with, set_room_state_with, stop_turn_with,
};
use ai_chatrooms::drivers::fake::{
    FAKE_MODEL, FakeBus, FakeCall, FakeControl, FakeProvider, FakeScript, FakeSteer, FakeStep,
    FakeTurn,
};
use ai_chatrooms::drivers::{Capabilities, DriverFactory};
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::export::{ExportError, SavePanel};
use ai_chatrooms::model::{
    AgentDefaults, ApprovalAnswer, CredentialState, Delivery, DeliveryState, EndReason,
    ExportFormat, MemberErrorKind, MemberId, MemberState, MemberView, MessageDraft, NewAgent,
    NewRoom, NotificationSettings, PermissionId, PermissionPreset, ProviderId, ProviderSettings,
    RoleDefault, RoomAction, RoomEventKind, RoomId, RoomSettings, Route, TurnEventKind,
};
use ai_chatrooms::notify::{Desktop, NotifierOptions, Permission};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::DATABASE_FILE;
use async_trait::async_trait;
use common::{HttpFakeBus, Sink, WAIT, call_over_http, eventually, eventually_or};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The provider with each capability.
const P_MAIN: &str = "fake";
/// No `compact`: Compact is a restart with handoff (design-m3 8.2).
const P_NC: &str = "fake-nc";
/// Its `SessionReady` gives the API-key route.
const P_KEY: &str = "fake-key";
/// M5 (`docs/design-m5.md`, section 13.1): the provider of the moderator of
/// each room. It has no script, so it allows each gate item.
const P_MOD: &str = "fake-mod";

const MAIN: &str = "main";
const SECOND: &str = "second";

// The agents of the room "main".
/// Its turn takes each steer at once (Codex, a Claude steer at a tool
/// boundary).
const IMPL: &str = "impl";
/// Holds each steer as its next turn (Claude with no later tool boundary).
const HOLDER: &str = "holder";
const NC: &str = "nc";
/// The role preset with a default (step 1).
const REVIEWER: &str = "reviewer";
// The agents of the room "second".
const KEYED: &str = "keyed";
const WORKER: &str = "worker";

/// The text of the steered input (`templates/steer_input.txt`).
const STEER_TEXT: &str = "urgent message for you";

/// A text in each message, turn input, steered row and approval input of
/// the room "main". After the delete no database file holds it.
const MARK: &str = "MAIN-ROOM-MARKER-5e2c";
/// A message of the room "second", which the delete does not touch.
const SECOND_ROOM_TEXT: &str = "SECOND-ROOM-TEXT-0b17: the second room works on";
/// The input of the approval request. No export and no notice holds it.
const APPROVAL_INPUT: &str = "APPROVAL-INPUT-MARKER-91d0";

/// The merge window of the notifier in the test.
const WINDOW: Duration = Duration::from_millis(150);

fn prompt_of(name: &str) -> String {
    format!("agent-prompt-of-{name}.")
}

fn provider_of(name: &str) -> &'static str {
    match name {
        NC => P_NC,
        KEYED | "solo" => P_KEY,
        "moderator" => P_MOD,
        _ => P_MAIN,
    }
}

/// An urgent body with a run of three backticks: its Markdown fence has
/// four.
fn urgent_a() -> String {
    format!("{MARK} URGENT-A: look at ```the parser``` first.")
}

fn urgent(label: &str) -> String {
    format!("{MARK} {label}: stop and check the totals.")
}

// ---------------------------------------------------------------------------
// The scripts
// ---------------------------------------------------------------------------

fn wait(gate: &str) -> FakeStep {
    FakeStep::Wait(gate.to_owned())
}

fn turn(steps: Vec<FakeStep>) -> FakeTurn {
    FakeTurn::new(steps)
}

fn ask(id: &str) -> FakeStep {
    let command = format!("cat {APPROVAL_INPUT} {MARK}");
    FakeStep::PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".to_owned(),
        input: json!({ "command": command }),
        key: json!({ "command": command, "tool": "Bash" }).to_string(),
        note: None,
        shell: None,
    }
}

fn hold(gate: Option<&str>, text: &str) -> FakeSteer {
    FakeSteer::Hold {
        gate: gate.map(str::to_owned),
        steps: vec![FakeStep::Text(text.to_owned())],
    }
}

/// The script of each agent that takes its script by its prompt.
fn scripts() -> Vec<(&'static str, FakeScript)> {
    vec![
        (
            IMPL,
            FakeScript {
                // Step 2: the turn waits, then sends to the human over the
                // HTTP bus. Each steer: `Take` (the default).
                turns: vec![turn(vec![
                    wait("impl-1"),
                    FakeStep::Send {
                        to: vec!["human".to_owned()],
                        body: format!("{MARK} impl: done, the parser is checked."),
                        kind: None,
                    },
                ])],
                ..FakeScript::default()
            },
        ),
        (
            HOLDER,
            FakeScript {
                turns: vec![
                    turn(vec![wait("hold-1")]),
                    turn(vec![wait("hold-2")]),
                    // The task after the pause.
                    turn(Vec::new()),
                    turn(vec![wait("hold-3")]),
                ],
                steers: vec![
                    hold(None, "held turn 1"),
                    hold(None, "held turn 2"),
                    // A held steer that never starts: Stop turn cancels it.
                    hold(Some("never"), "held turn 3"),
                ],
                ..FakeScript::default()
            },
        ),
        (
            NC,
            FakeScript {
                // The handoff turn of the Compact (a restart with handoff).
                turns: vec![turn(vec![
                    wait("nc-handoff"),
                    FakeStep::Text("nc note: the parser is half done.".to_owned()),
                ])],
                ..FakeScript::default()
            },
        ),
        (
            REVIEWER,
            FakeScript {
                turns: vec![
                    // The core crashes while this request waits.
                    turn(vec![ask("p1"), wait("never")]),
                    // The same delivery again after the crash.
                    turn(vec![FakeStep::Text("reviewed".to_owned())]),
                    // The request after the crash.
                    turn(vec![ask("p2"), FakeStep::Text("reviewed again".to_owned())]),
                ],
                ..FakeScript::default()
            },
        ),
        (
            "solo",
            FakeScript {
                turns: vec![turn(vec![wait("key-1")])],
                ..FakeScript::default()
            },
        ),
        (
            // Each turn of the worker writes a turn event, so that step 5
            // sees the events of the second room.
            WORKER,
            FakeScript {
                turns: (0..4)
                    .map(|_| turn(vec![FakeStep::Text("worker: done".to_owned())]))
                    .collect(),
                ..FakeScript::default()
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// The stand-ins: the desktop and the save panel
// ---------------------------------------------------------------------------

/// A stand-in desktop that records each notice. The main window never has
/// the focus, and the OS permits notices.
#[derive(Default)]
struct RecordingDesktop {
    focused: AtomicBool,
    shown: Mutex<Vec<String>>,
}

impl RecordingDesktop {
    fn shown(&self) -> Vec<String> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The notices that hold `text`.
    fn count(&self, text: &str) -> usize {
        self.shown()
            .iter()
            .filter(|notice| notice.contains(text))
            .count()
    }
}

impl Desktop for RecordingDesktop {
    fn is_focused(&self) -> bool {
        self.focused.load(Ordering::SeqCst)
    }

    fn permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn request_permission(&self) -> Result<Permission, String> {
        Ok(Permission::Granted)
    }

    fn show(&self, text: &str) -> Result<(), String> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(text.to_owned());
        Ok(())
    }
}

/// A stand-in for the save panel: it records each suggested name and gives
/// its path.
struct StandInPanel {
    path: PathBuf,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl SavePanel for StandInPanel {
    async fn choose(
        &self,
        suggested: &str,
        _format: ExportFormat,
    ) -> Result<Option<PathBuf>, ExportError> {
        self.asked.lock().unwrap().push(suggested.to_owned());
        Ok(Some(self.path.clone()))
    }
}

fn notifier_options() -> NotifierOptions {
    NotifierOptions {
        window: WINDOW,
        max_per_window: 100,
        focus_cache: Duration::ZERO,
        ..NotifierOptions::default()
    }
}

/// The notices of the test: each kind except "room quiet", which each burst
/// of work in a room gives.
fn notification_settings() -> NotificationSettings {
    NotificationSettings {
        approval: true,
        agent_error: true,
        guardrail: true,
        quiet: false,
        api_key_route: true,
    }
}

// ---------------------------------------------------------------------------
// git, isolated from the configuration of the user (as `m2_scenario.rs`)
// ---------------------------------------------------------------------------

fn git_env(root: &Path) -> BTreeMap<OsString, OsString> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let global = root.join("gitconfig");
    std::fs::write(&global, "").unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    [
        ("PATH", path),
        ("HOME", home.into_os_string()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", global.into_os_string()),
        ("GIT_CEILING_DIRECTORIES", root.as_os_str().to_owned()),
        ("GIT_AUTHOR_NAME", "Test".into()),
        ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
        ("GIT_COMMITTER_NAME", "Test".into()),
        ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
    ]
    .into_iter()
    .map(|(name, value)| (OsString::from(name), value))
    .collect()
}

fn git(env: &BTreeMap<OsString, OsString>, dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .env_clear()
        .envs(env)
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A git repository with one commit at `root/repo`.
fn make_repo(env: &BTreeMap<OsString, OsString>, root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(env, &repo, &["init", "-q"]);
    std::fs::write(repo.join("README.md"), "invoices\n").unwrap();
    git(env, &repo, &["add", "README.md"]);
    git(env, &repo, &["commit", "-q", "-m", "init"]);
    repo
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
    root: PathBuf,
    data: PathBuf,
    repo: PathBuf,
    git_env: BTreeMap<OsString, OsString>,
    /// In the order of `P_MAIN`, `P_NC`, `P_KEY`, `P_MOD`.
    fakes: Vec<(&'static str, Fake)>,
    desktop: Arc<RecordingDesktop>,
    /// The sink of the core that runs now.
    sink: Mutex<Arc<Sink>>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The real path, so that each path that the core compares is equal.
        let root = ai_chatrooms::process::platform::canonicalize(dir.path()).unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let git_env = git_env(&root);
        let repo = make_repo(&git_env, &root);
        let bus = Arc::new(HttpFakeBus::default());
        let fakes: Vec<(&'static str, Fake)> = [P_MAIN, P_NC, P_KEY, P_MOD]
            .into_iter()
            .map(|id| {
                let (provider, control) = FakeProvider::new(id);
                control.bus(bus.clone() as Arc<dyn FakeBus>);
                (id, Fake { provider, control })
            })
            .collect();
        let h = Self {
            _dir: dir,
            root,
            data,
            repo,
            git_env,
            fakes,
            desktop: Arc::new(RecordingDesktop::default()),
            sink: Mutex::new(Arc::new(Sink::default())),
        };
        let nc = h.fake(P_NC);
        nc.set_capabilities(Capabilities {
            compact: false,
            compact_keep: false,
            ..h.provider(P_NC).capabilities()
        });
        h.fake(P_KEY).set_ready_route(Some(Route::ApiKey));
        for (name, script) in scripts() {
            h.control(name).script_for_text(&prompt_of(name), script);
        }
        h
    }

    fn entry(&self, provider: &str) -> &Fake {
        &self.fakes.iter().find(|(id, _)| *id == provider).unwrap().1
    }

    fn fake(&self, provider: &str) -> &FakeControl {
        &self.entry(provider).control
    }

    fn provider(&self, provider: &str) -> &Arc<FakeProvider> {
        &self.entry(provider).provider
    }

    /// The fake of the agent `name`.
    fn control(&self, name: &str) -> &FakeControl {
        self.fake(provider_of(name))
    }

    fn sink(&self) -> Arc<Sink> {
        self.sink.lock().unwrap().clone()
    }

    /// Starts a core on the data directory, with a new sink and the
    /// stand-in desktop of the harness.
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
            "4.0.0",
            &self.data,
            self.fakes
                .iter()
                .map(|(_, fake)| fake.provider.clone() as Arc<dyn DriverFactory>)
                .collect(),
            sink as Arc<dyn EventSink>,
            // The agent environment is also the environment of git.
            ProviderOptions::for_fake_providers(self.git_env.clone(), &ids),
        )
        .with_notifier_options(
            Arc::clone(&self.desktop) as Arc<dyn Desktop>,
            notifier_options(),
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
    /// tests of `tests/supervisor.rs` (issue #352): a connection of the old
    /// core that is still open can keep the write lock until its background
    /// close, and the startup of the new core then waits out the busy
    /// timeout.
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
            CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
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

    async fn wait_delivery(
        &self,
        core: &Core,
        room: &RoomId,
        seq: i64,
        member: &MemberId,
        state: DeliveryState,
    ) -> Delivery {
        eventually_or(
            &self.sink(),
            &format!("the delivery of #{seq} is {state:?}"),
            async || delivery(core, room, seq, member).await.state == state,
            async || describe_members(core, room).await,
        )
        .await;
        delivery(core, room, seq, member).await
    }

    /// Waits until the desktop shows `count` notices that hold `text`.
    async fn wait_notices(&self, text: &str, count: usize) {
        self.until(&format!("{count} notices with {text:?}"), async || {
            self.desktop.count(text) >= count
        })
        .await;
        assert_eq!(
            self.desktop.count(text),
            count,
            "the notices: {:?}",
            self.desktop.shown()
        );
    }

    /// Posts a task to `name` and waits until its turn runs and its `turns`
    /// row exists. The member is `running` from the claim, before the row
    /// (`BeginTurn` after `TurnStarted`), so the test waits for the row too
    /// (review of PR #350).
    async fn running_turn(
        &self,
        core: &Core,
        room: &RoomId,
        name: &str,
        member: &MemberId,
        body: &str,
    ) -> i64 {
        let prompts = prompts(self.control(name), member).len();
        let turns = counted_turns(core, member).await;
        let seq = post(core, room, name, body, false).await;
        self.until(&format!("the prompt of {body:?}"), async || {
            prompts_of(self.control(name), member) > prompts
        })
        .await;
        self.wait_state(core, room, name, MemberState::Running)
            .await;
        self.until(&format!("the turns row of {body:?}"), async || {
            counted_turns(core, member).await > turns
        })
        .await;
        seq
    }

    /// Posts an urgent message and waits until the driver got its steer.
    async fn steered(
        &self,
        core: &Core,
        room: &RoomId,
        name: &str,
        member: &MemberId,
        body: &str,
    ) -> i64 {
        let before = steers(self.control(name), member).len();
        let seq = post(core, room, name, body, true).await;
        self.until(&format!("the steer of {body:?}"), async || {
            steers(self.control(name), member).len() > before
        })
        .await;
        seq
    }
}

// ---------------------------------------------------------------------------
// The wizard input (step 1)
// ---------------------------------------------------------------------------

/// The input of the New room wizard for one agent, as the agent form fills
/// it (`docs/design-m4.md`, sections 3.1 and 14.3): the defaults for new
/// agents, then the default of the role preset `role`. A model that
/// `list_models` does not give is dropped.
async fn wizard_agent(core: &Core, name: &str, role: &str) -> NewAgent {
    let defaults = get_agent_defaults_with(core).await.unwrap();
    let role_default = defaults.roles.get(role).cloned().unwrap_or_default();
    let provider = role_default
        .provider
        .clone()
        .unwrap_or_else(|| ProviderId::from(provider_of(name)));
    let models = list_models_with(core, provider.clone(), false)
        .await
        .unwrap();
    let model = role_default
        .model
        .filter(|model| models.models.iter().any(|option| option.id == *model));
    NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: role.to_owned(),
        provider,
        model,
        effort: role_default.effort,
        prompt: prompt_of(name),
        is_moderator: false,
        worktree: defaults.worktree,
        permission_preset: defaults.permission_preset,
        context_policy: None,
        compact_threshold: None,
    }
}

/// The input of the wizard for a room: the defaults for new rooms.
async fn wizard_room(core: &Core, name: &str, repo: &Path, agents: Vec<NewAgent>) -> NewRoom {
    NewRoom {
        full_auto: false,
        name: name.to_owned(),
        brief: format!("The brief of {name}."),
        repo_path: repo.to_string_lossy().into_owned(),
        agents,
        base_branch: None,
        settings: get_room_defaults_with(core).await.unwrap(),
        moderator: None,
    }
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

/// Creates the room. M5: a spec with no moderator gets the moderator
/// `moderator` of `P_MOD`.
async fn create(core: &Core, mut spec: NewRoom) -> (RoomId, HashMap<String, MemberId>) {
    if spec.moderator.is_none() {
        spec.moderator = Some(ai_chatrooms::model::NewModerator {
            name: "moderator".to_owned(),
            settings: ai_chatrooms::model::ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(P_MOD),
                model: None,
                effort: None,
                prompt: prompt_of("moderator"),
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

async fn post(core: &Core, room: &RoomId, to: &str, body: &str, urgent: bool) -> i64 {
    let draft = MessageDraft {
        to: vec![to.to_owned()],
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

async fn member(core: &Core, room: &RoomId, name: &str) -> MemberView {
    get_room_with(core, room.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .find(|member| member.name == name)
        .unwrap_or_else(|| panic!("no member {name}"))
}

async fn describe_members(core: &Core, room: &RoomId) -> String {
    let Ok(snapshot) = get_room_with(core, room.clone()).await else {
        return "the room is gone".to_owned();
    };
    snapshot
        .members
        .iter()
        .map(|member| {
            format!(
                "{}: state {:?}, error {:?}, hold {:?}, pending {}",
                member.name, member.state, member.error, member.hold, member.pending_deliveries,
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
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

/// The count of counted turns of the member (the turn rate of PRD 7.5).
async fn counted_turns(core: &Core, member: &MemberId) -> usize {
    core.store().turn_starts(member, 0).await.unwrap().len()
}

/// `rooms.turns_used` (the turn budget of PRD 7.5).
async fn turns_used(core: &Core, room: &RoomId) -> u32 {
    core.store().room(room).await.unwrap().unwrap().turns_used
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

fn prompts_of(fake: &FakeControl, member: &MemberId) -> usize {
    prompts(fake, member).len()
}

fn steers(fake: &FakeControl, member: &MemberId) -> Vec<String> {
    fake.calls(member)
        .into_iter()
        .filter_map(|call| match call {
            FakeCall::Steer(text) => Some(text),
            _ => None,
        })
        .collect()
}

/// The routes of the `RouteChanged` events of `member` in a sink, in order.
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

/// A read-only connection of the test to the database of the core.
async fn raw(data: &Path) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    sqlx::sqlite::SqliteConnectOptions::new()
        .filename(data.join(DATABASE_FILE))
        .read_only(true)
        .connect()
        .await
        .unwrap()
}

/// The session row IDs and the vendor session IDs of the members `ids`.
async fn session_ids(data: &Path, ids: &[MemberId]) -> Vec<String> {
    use sqlx::Connection;
    let mut db = raw(data).await;
    let ids = serde_json::to_string(&ids.iter().map(MemberId::as_str).collect::<Vec<_>>()).unwrap();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, vendor_session_id FROM sessions \
         WHERE member_id IN (SELECT value FROM json_each(?))",
    )
    .bind(ids)
    .fetch_all(&mut db)
    .await
    .unwrap();
    db.close().await.unwrap();
    rows.into_iter()
        .flat_map(|(id, vendor)| [id, vendor])
        .collect()
}

/// The count of rows of each table that names the room or one of `ids`.
async fn rows_of(data: &Path, room: &RoomId, ids: &[MemberId]) -> Vec<(&'static str, i64)> {
    use sqlx::Connection;
    let mut db = raw(data).await;
    let ids = serde_json::to_string(&ids.iter().map(MemberId::as_str).collect::<Vec<_>>()).unwrap();
    let members = "(SELECT value FROM json_each(?2))";
    let queries = [
        (
            "rooms",
            "SELECT COUNT(*) FROM rooms WHERE id = ?1".to_owned(),
        ),
        (
            "members",
            format!("SELECT COUNT(*) FROM members WHERE room_id = ?1 OR id IN {members}"),
        ),
        (
            "messages",
            "SELECT COUNT(*) FROM messages WHERE room_id = ?1".to_owned(),
        ),
        (
            "deliveries",
            format!("SELECT COUNT(*) FROM deliveries WHERE room_id = ?1 OR recipient IN {members}"),
        ),
        (
            "routing_decisions",
            "SELECT COUNT(*) FROM routing_decisions WHERE room_id = ?1".to_owned(),
        ),
        (
            "room_events",
            "SELECT COUNT(*) FROM room_events WHERE room_id = ?1".to_owned(),
        ),
        (
            "turns",
            format!("SELECT COUNT(*) FROM turns WHERE member_id IN {members}"),
        ),
        (
            "turn_events",
            // The events of the turns of the members, and each event with
            // no turn row (the events of a deleted turn).
            format!(
                "SELECT COUNT(*) FROM turn_events WHERE turn_id NOT IN (SELECT id FROM turns) \
                 OR turn_id IN (SELECT id FROM turns WHERE member_id IN {members})"
            ),
        ),
        (
            "sessions",
            format!("SELECT COUNT(*) FROM sessions WHERE member_id IN {members}"),
        ),
        (
            "approvals",
            format!("SELECT COUNT(*) FROM approvals WHERE room_id = ?1 OR member_id IN {members}"),
        ),
        (
            "child_processes",
            format!(
                "SELECT COUNT(*) FROM child_processes WHERE ended_at IS NOT NULL AND owner IN {members}"
            ),
        ),
    ];
    let mut counts = Vec::new();
    for (table, sql) in queries {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(room.as_str())
            .bind(&ids)
            .fetch_one(&mut db)
            .await
            .unwrap();
        counts.push((table, count));
    }
    db.close().await.unwrap();
    counts
}

/// Checks that the bus refuses the token of `url` (HTTP 404). A tool error
/// is not enough: a live token of a deleted member also gets one.
async fn assert_token_dead(url: &str, what: &str) {
    let error = call_over_http(url, "members", json!({}))
        .await
        .expect_err(what);
    assert!(
        error.message.contains("HTTP 404"),
        "{what}: the bus took the token: {}",
        error.message
    );
}

/// The bytes of each database file (the database, the WAL and the shared
/// memory file) that hold `text`.
fn database_files_with(data: &Path, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = data.join(format!("{DATABASE_FILE}{suffix}"));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes
            .windows(text.len())
            .any(|window| window == text.as_bytes())
        {
            found.push(path.to_string_lossy().into_owned());
        }
    }
    found
}

// ---------------------------------------------------------------------------
// The main test
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::too_many_lines, reason = "One scenario, step by step.")]
async fn m4_scenario() {
    let h = Harness::new();
    let core = h.start().await;
    set_notification_settings_with(&core, notification_settings())
        .await
        .unwrap();

    // -----------------------------------------------------------------
    // Step 1: the defaults (PRD 13 M4 "done when", part 2).
    // -----------------------------------------------------------------
    let mut defaults = get_agent_defaults_with(&core).await.unwrap();
    defaults.permission_preset = PermissionPreset::Ask;
    defaults.worktree = true;
    defaults.roles = BTreeMap::from([(
        REVIEWER.to_owned(),
        RoleDefault {
            provider: None,
            model: Some(FAKE_MODEL.to_owned()),
            effort: None,
        },
    )]);
    // The form loaded the stored preset (phone issue 1.3).
    let loaded = get_agent_defaults_with(&core)
        .await
        .unwrap()
        .permission_preset;
    set_agent_defaults_with(&core, defaults.clone(), loaded)
        .await
        .unwrap();
    assert_eq!(get_agent_defaults_with(&core).await.unwrap(), defaults);
    let room_defaults = RoomSettings {
        depth_cap: Some(5),
        ..RoomSettings::default()
    };
    set_room_defaults_with(&core, room_defaults).await.unwrap();

    let mut agents = Vec::new();
    for (name, role) in [
        (IMPL, "implementer"),
        (HOLDER, "implementer"),
        (NC, "writer"),
        (REVIEWER, REVIEWER),
    ] {
        agents.push(wizard_agent(&core, name, role).await);
    }
    let spec = wizard_room(&core, MAIN, &h.repo, agents).await;
    let (main, ids) = create(&core, spec).await;
    for name in [IMPL, HOLDER, NC, REVIEWER] {
        h.wait_state(&core, &main, name, MemberState::Idle).await;
    }
    let check_main = async |core: &Core| {
        assert_eq!(
            core.store().room(&main).await.unwrap().unwrap().settings,
            room_defaults
        );
        for name in [IMPL, HOLDER, NC, REVIEWER] {
            let view = member(core, &main, name).await;
            assert_eq!(
                view.permission_preset,
                Some(PermissionPreset::Ask),
                "{name}"
            );
            assert!(view.worktree_path.is_some(), "{name}");
            let expected = (name == REVIEWER).then(|| FAKE_MODEL.to_owned());
            assert_eq!(view.model, expected, "{name}");
            let settings = get_member_settings_with(core, view.id.clone())
                .await
                .unwrap();
            assert_eq!(settings.permission_preset, PermissionPreset::Ask, "{name}");
            assert_eq!(settings.model, view.model, "{name}");
        }
    };
    check_main(&core).await;
    // The reviewer started with the model of its role default.
    let reviewer = ids[REVIEWER].clone();
    assert_eq!(
        h.control(REVIEWER)
            .launches(&reviewer)
            .last()
            .unwrap()
            .model
            .as_deref(),
        Some(FAKE_MODEL)
    );

    // The defaults change again: the room and its agents keep their values;
    // the next new room and agents take the new ones.
    let new_defaults = AgentDefaults {
        permission_preset: PermissionPreset::FullAuto,
        worktree: false,
        roles: BTreeMap::new(),
        ..defaults
    };
    set_agent_defaults_with(&core, new_defaults, PermissionPreset::Ask)
        .await
        .unwrap();
    let new_room_defaults = RoomSettings {
        depth_cap: Some(7),
        ..RoomSettings::default()
    };
    set_room_defaults_with(&core, new_room_defaults)
        .await
        .unwrap();
    check_main(&core).await;
    let agents = vec![
        wizard_agent(&core, KEYED, "implementer").await,
        wizard_agent(&core, WORKER, REVIEWER).await,
    ];
    let spec = wizard_room(&core, SECOND, &h.repo, agents).await;
    let (second, second_ids) = create(&core, spec).await;
    for name in [KEYED, WORKER] {
        h.wait_state(&core, &second, name, MemberState::Idle).await;
        let view = member(&core, &second, name).await;
        assert_eq!(view.permission_preset, Some(PermissionPreset::FullAuto));
        assert_eq!(view.model, None);
        assert_eq!(view.worktree_path, None);
    }
    assert_eq!(
        core.store().room(&second).await.unwrap().unwrap().settings,
        new_room_defaults
    );
    // The member of the key provider starts on the API key: one
    // `RouteChanged` and one notice.
    let keyed = second_ids[KEYED].clone();
    let worker = second_ids[WORKER].clone();
    h.until("the route event of keyed", async || {
        route_changes(&h.sink(), &keyed) == [Route::ApiKey]
    })
    .await;
    assert_eq!(
        member(&core, &second, KEYED).await.route,
        Some(Route::ApiKey)
    );
    let key_notice = format!("\"{SECOND}\": \"{KEYED}\" now uses your API key");
    h.wait_notices(&key_notice, 1).await;

    // -----------------------------------------------------------------
    // Step 2: steer (design-m4 7.4 to 7.7).
    // -----------------------------------------------------------------
    // (a) A driver that takes the steer at once.
    let impl_id = ids[IMPL].clone();
    let counted = counted_turns(&core, &impl_id).await;
    let used = turns_used(&core, &main).await;
    let task = h
        .running_turn(&core, &main, IMPL, &impl_id, &format!("{MARK} task A"))
        .await;
    let urgent_a_seq = h.steered(&core, &main, IMPL, &impl_id, &urgent_a()).await;
    let steer = &steers(h.control(IMPL), &impl_id)[0];
    assert!(steer.contains(STEER_TEXT), "{steer}");
    assert!(steer.contains(&urgent_a()), "{steer}");
    assert_eq!(
        delivery(&core, &main, urgent_a_seq, &impl_id).await.state,
        DeliveryState::InTurn
    );
    h.fake(P_MAIN).release("impl-1");
    let first = h
        .wait_delivery(&core, &main, task, &impl_id, DeliveryState::Done)
        .await;
    let second_done = h
        .wait_delivery(&core, &main, urgent_a_seq, &impl_id, DeliveryState::Done)
        .await;
    assert_eq!(first.turn_id, second_done.turn_id);
    assert_eq!((first.attempts, second_done.attempts), (0, 0));
    h.wait_state(&core, &main, IMPL, MemberState::Idle).await;
    assert_eq!(counted_turns(&core, &impl_id).await, counted + 1);
    assert_eq!(turns_used(&core, &main).await, used + 1, "one counted turn");
    let turns = read_transcript_with(&core, impl_id.clone(), None, None, None)
        .await
        .unwrap();
    let steered_turn = turns
        .iter()
        .find(|turn| Some(&turn.id) == first.turn_id.as_ref())
        .expect("the turn of the steer");
    let rows: Vec<_> = steered_turn
        .events
        .iter()
        .filter(|event| event.kind == TurnEventKind::Steered)
        .collect();
    assert_eq!(rows.len(), 1, "{:?}", steered_turn.events);
    assert!(rows[0].payload.contains("URGENT-A"), "{}", rows[0].payload);
    // The send of the turn went over the HTTP bus.
    let messages = read_messages_with(&core, main.clone(), Some(0), None)
        .await
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.body.contains("impl: done") && message.depth == 1),
        "the send of impl over the bus"
    );

    // (b) A driver that holds the steer as its next turn.
    let holder = ids[HOLDER].clone();
    let counted = counted_turns(&core, &holder).await;
    let used = turns_used(&core, &main).await;
    let task = h
        .running_turn(&core, &main, HOLDER, &holder, &format!("{MARK} task B"))
        .await;
    let prompts_before = prompts_of(h.control(HOLDER), &holder);
    let urgent_b = h
        .steered(&core, &main, HOLDER, &holder, &urgent("URGENT-B"))
        .await;
    h.fake(P_MAIN).release("hold-1");
    let first = h
        .wait_delivery(&core, &main, task, &holder, DeliveryState::Done)
        .await;
    let held = h
        .wait_delivery(&core, &main, urgent_b, &holder, DeliveryState::Done)
        .await;
    assert_ne!(first.turn_id, held.turn_id);
    assert_eq!((first.attempts, held.attempts), (0, 0));
    h.wait_state(&core, &main, HOLDER, MemberState::Idle).await;
    assert_eq!(
        prompts_of(h.control(HOLDER), &holder),
        prompts_before,
        "no prompt for the held turn"
    );
    assert_eq!(counted_turns(&core, &holder).await, counted + 2);
    // The held turn holds only an urgent delivery, and it is a room turn.
    assert_eq!(turns_used(&core, &main).await, used + 2, "two room turns");
    let turns = read_transcript_with(&core, holder.clone(), None, None, None)
        .await
        .unwrap();
    let held_turn = turns
        .iter()
        .find(|turn| Some(&turn.id) == held.turn_id.as_ref())
        .expect("the held turn");
    assert!(held_turn.input.contains("URGENT-B"), "{}", held_turn.input);
    assert!(held_turn.input.contains(STEER_TEXT), "{}", held_turn.input);

    // (c) The same, and the human pauses the room during the turn: the held
    // turn runs, then the hub holds the member (decision 8).
    let task = h
        .running_turn(&core, &main, HOLDER, &holder, &format!("{MARK} task C"))
        .await;
    let urgent_c = h
        .steered(&core, &main, HOLDER, &holder, &urgent("URGENT-C"))
        .await;
    set_room_state_with(&core, main.clone(), RoomAction::Pause)
        .await
        .unwrap();
    let later = post(
        &core,
        &main,
        HOLDER,
        &format!("{MARK} after the pause"),
        false,
    )
    .await;
    h.fake(P_MAIN).release("hold-2");
    h.wait_delivery(&core, &main, task, &holder, DeliveryState::Done)
        .await;
    h.wait_delivery(&core, &main, urgent_c, &holder, DeliveryState::Done)
        .await;
    h.wait_state(&core, &main, HOLDER, MemberState::Held).await;
    assert_eq!(
        delivery(&core, &main, later, &holder).await.state,
        DeliveryState::Pending
    );
    set_room_state_with(&core, main.clone(), RoomAction::Resume)
        .await
        .unwrap();
    h.wait_delivery(&core, &main, later, &holder, DeliveryState::Done)
        .await;
    h.wait_state(&core, &main, HOLDER, MemberState::Idle).await;

    // (d) Stop turn while the held steer did not start: the interrupt
    // cancels it (PRD 6.1), its delivery goes back to `pending` with no
    // attempt, and the next turn takes it.
    let task = h
        .running_turn(&core, &main, HOLDER, &holder, &format!("{MARK} task D"))
        .await;
    let urgent_d = h
        .steered(&core, &main, HOLDER, &holder, &urgent("URGENT-D"))
        .await;
    stop_turn_with(&core, holder.clone()).await.unwrap();
    let stopped = h
        .wait_delivery(&core, &main, task, &holder, DeliveryState::Done)
        .await;
    let again = h
        .wait_delivery(&core, &main, urgent_d, &holder, DeliveryState::Done)
        .await;
    assert_eq!(again.attempts, 0);
    assert_ne!(stopped.turn_id, again.turn_id);
    assert!(
        h.control(HOLDER)
            .calls(&holder)
            .contains(&FakeCall::Interrupt)
    );
    let last = prompts(h.control(HOLDER), &holder).pop().unwrap();
    assert!(last.contains("URGENT-D"), "{last}");
    h.wait_state(&core, &main, HOLDER, MemberState::Idle).await;

    // -----------------------------------------------------------------
    // Step 3: no steer in a step (decision 8).
    // -----------------------------------------------------------------
    let nc = ids[NC].clone();
    compact_member_with(&core, nc.clone(), None).await.unwrap();
    h.wait_state(&core, &main, NC, MemberState::Compacting)
        .await;
    let urgent_nc = post(&core, &main, NC, &urgent("URGENT-NC"), true).await;
    assert_eq!(
        delivery(&core, &main, urgent_nc, &nc).await.state,
        DeliveryState::Pending
    );
    h.fake(P_NC).release("nc-handoff");
    let done = h
        .wait_delivery(&core, &main, urgent_nc, &nc, DeliveryState::Done)
        .await;
    assert_eq!(done.attempts, 0);
    assert!(steers(h.fake(P_NC), &nc).is_empty(), "no steer in a step");
    let last = prompts(h.fake(P_NC), &nc).pop().unwrap();
    assert!(last.contains("URGENT-NC"), "{last}");
    h.wait_state(&core, &main, NC, MemberState::Idle).await;

    // -----------------------------------------------------------------
    // Step 6: one approval notice (PRD 13 M4 "done when", decision 9).
    // -----------------------------------------------------------------
    let review = post(
        &core,
        &main,
        REVIEWER,
        &format!("{MARK} review the parser"),
        false,
    )
    .await;
    h.wait_state(&core, &main, REVIEWER, MemberState::NeedsApproval)
        .await;
    h.until("the row of the request", async || {
        list_approvals_with(&core).await.unwrap().len() == 1
    })
    .await;
    let approval_notice = format!("\"{MAIN}\": \"{REVIEWER}\" needs approval");
    h.wait_notices(&approval_notice, 1).await;
    for notice in h.desktop.shown() {
        assert!(
            !notice.contains(MARK) && !notice.contains(APPROVAL_INPUT),
            "a notice holds a private text: {notice}"
        );
    }

    // -----------------------------------------------------------------
    // A crash in the middle, with the request open.
    // -----------------------------------------------------------------
    assert_eq!(
        delivery(&core, &main, review, &reviewer).await.state,
        DeliveryState::InTurn
    );
    let every_agent: Vec<(&RoomId, &str, &MemberId)> = [IMPL, HOLDER, NC, REVIEWER]
        .into_iter()
        .map(|name| (&main, name, &ids[name]))
        .chain(
            [KEYED, WORKER]
                .into_iter()
                .map(|name| (&second, name, &second_ids[name])),
        )
        .collect();
    let launched: Vec<usize> = every_agent
        .iter()
        .map(|(_, name, id)| h.control(name).launches(id).len())
        .collect();
    let core = h.crash(core).await;
    // Each agent of both rooms starts again after the crash. The test waits
    // for each launch, and then for the idle state, before a later step
    // reads a state, a scratch folder or a bus URL: the startup empties the
    // scratch root, and the launch makes the folder of the agent again. The
    // idle state of the store before the crash is no proof of the launch, so
    // the launch comes first.
    for ((_, name, id), before) in every_agent.iter().zip(&launched) {
        h.until(
            &format!("the launch of {name} after the crash"),
            async || h.control(name).launches(id).len() > *before,
        )
        .await;
    }
    // The startup rule: the `in_turn` delivery went back to `pending` with
    // an attempt, and it runs again; the startup closed the request.
    let redone = h
        .wait_delivery(&core, &main, review, &reviewer, DeliveryState::Done)
        .await;
    assert_eq!(redone.attempts, 1);
    for (room, name, id) in &every_agent {
        h.wait_state(&core, room, name, MemberState::Idle).await;
        assert!(
            h.data.join(SCRATCH_DIR).join(id.as_str()).is_dir(),
            "the scratch folder of {name} after the crash"
        );
    }
    assert!(list_approvals_with(&core).await.unwrap().is_empty());
    assert!(core.store().open_approvals().await.unwrap().is_empty());
    // The member on the key resumed with no second `RouteChanged`.
    assert_eq!(route_changes(&h.sink(), &keyed), Vec::<Route>::new());
    assert_eq!(
        member(&core, &second, KEYED).await.route,
        Some(Route::ApiKey)
    );
    // A new request after the crash is the barrier: its notice comes after
    // each notice that an earlier signal can give, so a notice that came
    // again would show here (two notices, or "2 approvals wait").
    let review2 = post(
        &core,
        &main,
        REVIEWER,
        &format!("{MARK} review again"),
        false,
    )
    .await;
    h.wait_state(&core, &main, REVIEWER, MemberState::NeedsApproval)
        .await;
    h.wait_notices(&approval_notice, 2).await;
    assert_eq!(
        h.desktop.count("approvals wait"),
        0,
        "{:?}",
        h.desktop.shown()
    );
    assert_eq!(h.desktop.count(&key_notice), 1, "{:?}", h.desktop.shown());
    assert_eq!(
        h.desktop.count("stopped with an error"),
        0,
        "{:?}",
        h.desktop.shown()
    );
    let approvals = list_approvals_with(&core).await.unwrap();
    assert_eq!(approvals.len(), 1);
    answer_approval_with(&core, approvals[0].id.clone(), ApprovalAnswer::AllowOnce)
        .await
        .unwrap();
    h.wait_delivery(&core, &main, review2, &reviewer, DeliveryState::Done)
        .await;
    h.wait_state(&core, &main, REVIEWER, MemberState::Idle)
        .await;

    // -----------------------------------------------------------------
    // Step 4: export (PRD 13 M4 "done when", part 3).
    // -----------------------------------------------------------------
    let members: Vec<MemberView> = get_room_with(&core, main.clone()).await.unwrap().members;
    let member_ids: Vec<MemberId> = members.iter().map(|view| view.id.clone()).collect();
    let mut secrets = session_ids(&h.data, &member_ids).await;
    assert!(!secrets.is_empty());
    for view in members.iter().filter(|view| view.name != "human") {
        let url = h
            .control(&view.name)
            .launches(&view.id)
            .last()
            .unwrap()
            .bus_url
            .expose()
            .to_owned();
        secrets.push(url);
    }
    secrets.push(APPROVAL_INPUT.to_owned());
    let out = h.root.join("out");
    std::fs::create_dir_all(&out).unwrap();

    let panel = StandInPanel {
        path: out.join("main.json"),
        asked: Mutex::default(),
    };
    let receipt = export_room_with(&core, &panel, main.clone(), ExportFormat::Json)
        .await
        .unwrap()
        .expect("the panel gave a path");
    assert!(panel.asked.lock().unwrap()[0].starts_with("main-"));
    let text = std::fs::read_to_string(&receipt.path).unwrap();
    for secret in &secrets {
        assert!(
            !text.contains(secret.as_str()),
            "the JSON export holds {secret}"
        );
    }
    let json: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["format"], "aichatrooms.room-export");
    assert_eq!(json["appVersion"], "4.0.0");
    let urgent_rows: Vec<&Value> = json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["urgent"] == true)
        .collect();
    assert_eq!(urgent_rows.len(), 5, "the urgent messages of steps 2 and 3");
    let transcripts = json["transcripts"].as_array().unwrap();
    let names: Vec<&str> = transcripts
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    // M5: the moderator is an agent of the room, after the agents of the
    // spec (`docs/design-m5.md`, section 13.2).
    assert_eq!(names, [IMPL, HOLDER, NC, REVIEWER, "moderator"]);
    let impl_events: Vec<&Value> = transcripts[0]["turns"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|turn| turn["events"].as_array().unwrap())
        .filter(|event| event["kind"] == "steered")
        .collect();
    assert_eq!(impl_events.len(), 1);
    assert!(
        impl_events[0]["text"]
            .as_str()
            .unwrap()
            .contains("URGENT-A")
    );
    assert!(
        transcripts[1]["turns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|turn| turn["input"].as_str().unwrap().contains("URGENT-B")),
        "the held turn of holder"
    );

    let panel = StandInPanel {
        path: out.join("main.md"),
        asked: Mutex::default(),
    };
    let receipt = export_room_with(&core, &panel, main.clone(), ExportFormat::Markdown)
        .await
        .unwrap()
        .expect("the panel gave a path");
    assert!(panel.asked.lock().unwrap()[0].ends_with(".md"));
    let text = std::fs::read_to_string(&receipt.path).unwrap();
    for secret in &secrets {
        assert!(
            !text.contains(secret.as_str()),
            "the Markdown export holds {secret}"
        );
    }
    assert!(text.starts_with(&format!("# Room \"{MAIN}\"\n")), "{text}");
    assert!(text.contains("## Transcripts"));
    for name in [IMPL, HOLDER, NC, REVIEWER, "moderator"] {
        assert!(text.contains(&format!("### \"{name}\"")), "{name}");
    }
    // The fence rule: one backtick more than the longest run of the text.
    assert!(
        text.contains(&format!("````\n{}\n````\n", urgent_a())),
        "{text}"
    );
    assert!(text.contains("Urgent message:"), "the steered row");

    // -----------------------------------------------------------------
    // Step 5: delete (decision 7).
    // -----------------------------------------------------------------
    let error = delete_room_with(&core, main.clone()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(error.message.contains("running"), "{}", error.message);
    assert!(core.store().room(&main).await.unwrap().is_some());
    let worktrees: Vec<PathBuf> = members
        .iter()
        .filter_map(|view| view.worktree_path.as_ref().map(PathBuf::from))
        .collect();
    // M5 (section 10.1): the moderator has no worktree.
    assert_eq!(worktrees.len(), 4);
    let scratch: Vec<PathBuf> = member_ids
        .iter()
        .map(|id| h.data.join(SCRATCH_DIR).join(id.as_str()))
        .collect();
    let agents: Vec<&MemberView> = members.iter().filter(|view| view.name != "human").collect();
    for view in &agents {
        assert!(
            h.data.join(SCRATCH_DIR).join(view.id.as_str()).is_dir(),
            "the scratch folder of {}",
            view.name
        );
    }
    let urls: Vec<String> = agents
        .iter()
        .map(|view| {
            h.control(&view.name)
                .launches(&view.id)
                .last()
                .unwrap()
                .bus_url
                .expose()
                .to_owned()
        })
        .collect();
    // A turn in the second room, so that it has a row in each table that
    // the delete writes to.
    let before_delete = post(&core, &second, WORKER, "a task before the delete", false).await;
    h.wait_delivery(&core, &second, before_delete, &worker, DeliveryState::Done)
        .await;
    h.wait_state(&core, &second, WORKER, MemberState::Idle)
        .await;
    set_room_state_with(&core, main.clone(), RoomAction::Close)
        .await
        .unwrap();
    for name in [IMPL, HOLDER, NC, REVIEWER] {
        h.wait_state(&core, &main, name, MemberState::Stopped).await;
    }
    // The fake starts no process, so the test writes one ended process row
    // for an agent of each room. The delete removes the row of the deleted
    // room and keeps the row of the other room.
    let processes = core.store().process_log();
    for owner in [&impl_id, &worker] {
        let row = processes
            .record_spawning(owner.as_str(), "the marker of the test")
            .await
            .unwrap();
        processes
            .record_ended(&row, EndReason::Exited)
            .await
            .unwrap();
    }
    // The close revoked the token of each agent. A token that is still live
    // at the delete (for example from a launch that raced the close) must
    // also die: the delete revokes the token of each member itself. The test
    // issues such a token here.
    let bus = core.bus().expect("the core has a bus server");
    let late_url = bus
        .issue(&MemberRef {
            member: impl_id.clone(),
            room: main.clone(),
        })
        .unwrap();
    // #431: the token works only from the bound process (the test process).
    ai_chatrooms::drivers::fake::bind_test_process(&late_url).unwrap();
    call_over_http(late_url.expose(), "members", json!({}))
        .await
        .expect("the late token works before the delete");
    let second_members: Vec<MemberId> = get_room_with(&core, second.clone())
        .await
        .unwrap()
        .members
        .into_iter()
        .map(|view| view.id)
        .collect();
    let second_rows = rows_of(&h.data, &second, &second_members).await;
    assert!(
        second_rows
            .iter()
            // The second room has no moderator and no request.
            .filter(|(table, _)| !["approvals", "routing_decisions"].contains(table))
            .all(|(_, count)| *count > 0),
        "each table has rows of the second room: {second_rows:?}"
    );
    delete_room_with(&core, main.clone()).await.unwrap();
    assert_eq!(
        rows_of(&h.data, &second, &second_members).await,
        second_rows,
        "the delete kept each row of the second room"
    );
    let left: Vec<(&str, i64)> = rows_of(&h.data, &main, &member_ids)
        .await
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect();
    assert_eq!(left, Vec::<(&str, i64)>::new(), "rows of the deleted room");
    for path in &scratch {
        assert!(!path.exists(), "{}", path.display());
    }
    for path in &worktrees {
        assert!(path.is_dir(), "the worktree stays: {}", path.display());
    }
    assert_token_dead(late_url.expose(), "the late token").await;
    // The tokens of the launches: the close already revoked them.
    for url in &urls {
        assert_token_dead(url, "a token of a launch").await;
    }
    assert!(
        h.sink()
            .events()
            .iter()
            .any(|event| matches!(event, UiEvent::RoomDeleted(deleted) if deleted.room_id == main))
    );
    // The second room still runs.
    let task = post(&core, &second, WORKER, SECOND_ROOM_TEXT, false).await;
    h.wait_delivery(&core, &second, task, &worker, DeliveryState::Done)
        .await;
    h.shut_down(&core).await;
    drop(core);
    // No notice came again later than the waits above saw.
    assert_eq!(
        h.desktop.count(&approval_notice),
        2,
        "{:?}",
        h.desktop.shown()
    );
    assert_eq!(
        h.desktop.count("approvals wait"),
        0,
        "{:?}",
        h.desktop.shown()
    );
    assert_eq!(h.desktop.count(&key_notice), 1, "{:?}", h.desktop.shown());
    // The delete overwrote the text of the room (`secure_delete`), and the
    // checkpoints moved the pages out of the WAL file.
    assert_eq!(
        database_files_with(&h.data, MARK),
        Vec::<String>::new(),
        "a database file still holds a text of the deleted room"
    );
    // The control: the search finds a text of the room that stays.
    assert!(
        !database_files_with(&h.data, SECOND_ROOM_TEXT).is_empty(),
        "the search finds no text of the second room"
    );
}

// ---------------------------------------------------------------------------
// Step 7: the API-key route, with the knobs of the fake
// ---------------------------------------------------------------------------

/// Step 7 of section 15.1 with the knobs of `FakeProvider`: the scripted
/// route of `SessionReady` and the scripted credential check, and
/// `release_key_route` (the step of `set_provider_settings` of issue 3.2
/// when the opt-in goes off). The member starts on the key: one
/// `RouteChanged` and one notice. The opt-in goes off while a turn runs and
/// a delivery waits: the turn ends on the old driver, no turn starts on it,
/// and the new start gives the login error. With the login back, Retry
/// moves the member to the subscription with a second `RouteChanged`, and
/// the delivery runs.
///
/// Not covered here: the release while a launch is in flight with
/// `SessionReady { route: ApiKey }` held until the command returned. The
/// fake has no gate for a start (`FakeStart::Hang` never returns); the
/// machine tests of `supervisor/machine/session.rs` cover that case.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_api_key_route_ends_after_the_running_turn_and_comes_back() {
    let h = Harness::new();
    let core = h.start().await;
    set_notification_settings_with(&core, notification_settings())
        .await
        .unwrap();
    let key = h.fake(P_KEY);
    let spec = NewRoom {
        full_auto: false,
        name: "keyroom".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![NewAgent {
            about: String::new(),
            name: "solo".to_owned(),
            role: "the solo".to_owned(),
            provider: ProviderId::from(P_KEY),
            model: None,
            effort: None,
            prompt: prompt_of("solo"),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: None,
    };
    let (room, ids) = create(&core, spec).await;
    let solo = ids["solo"].clone();
    h.wait_state(&core, &room, "solo", MemberState::Idle).await;
    h.until("the route event", async || {
        route_changes(&h.sink(), &solo) == [Route::ApiKey]
    })
    .await;
    assert_eq!(
        member(&core, &room, "solo").await.route,
        Some(Route::ApiKey)
    );
    let key_notice = "\"keyroom\": \"solo\" now uses your API key";
    h.wait_notices(key_notice, 1).await;

    // The opt-in goes off while a turn runs on the key and a delivery
    // waits. The next check of the route procedure finds no route: here the
    // login error.
    let task = h
        .running_turn(&core, &room, "solo", &solo, "the long task")
        .await;
    key.set_credential_state(CredentialState::LoginNeeded);
    key.set_ready_route(Some(Route::Subscription));
    tokio::time::timeout(
        WAIT,
        core.supervisors()
            .release_key_route(ProviderId::from(P_KEY)),
    )
    .await
    .expect("the release returns while the turn runs")
    .unwrap();
    let before = prompts_of(key, &solo);
    let waiting = post(&core, &room, "solo", "the next task", false).await;
    key.release("key-1");
    h.wait_delivery(&core, &room, task, &solo, DeliveryState::Done)
        .await;
    h.until("the key driver is shut down", async || {
        key.calls(&solo).contains(&FakeCall::Shutdown)
    })
    .await;
    h.wait_state(&core, &room, "solo", MemberState::Error).await;
    let error = member(&core, &room, "solo").await.error.unwrap();
    assert_eq!(error.kind, MemberErrorKind::LoginNeeded, "{error:?}");
    assert_eq!(prompts_of(key, &solo), before, "no turn on the old driver");
    assert_eq!(
        delivery(&core, &room, waiting, &solo).await.state,
        DeliveryState::Pending
    );
    // No turn ran on the key driver after its shutdown.
    let shutdown = key
        .calls(&solo)
        .iter()
        .position(|call| *call == FakeCall::Shutdown)
        .unwrap();
    assert!(
        key.calls(&solo)[shutdown..]
            .iter()
            .all(|call| !matches!(call, FakeCall::Prompt(_))),
        "{:?}",
        key.calls(&solo)
    );

    // The login is back: Retry moves the member to the subscription.
    key.set_credential_state(CredentialState::Subscription);
    retry_member_with(&core, solo.clone()).await.unwrap();
    h.wait_delivery(&core, &room, waiting, &solo, DeliveryState::Done)
        .await;
    h.until("the route event of the subscription", async || {
        route_changes(&h.sink(), &solo) == [Route::ApiKey, Route::Subscription]
    })
    .await;
    h.wait_state(&core, &room, "solo", MemberState::Idle).await;
    assert_eq!(
        member(&core, &room, "solo").await.route,
        Some(Route::Subscription)
    );
    assert_eq!(h.desktop.count(key_notice), 1, "{:?}", h.desktop.shown());
    h.shut_down(&core).await;
}

/// Step 7 of section 15.1 through the commands of issue 3.2 (PR #349) and
/// issue #357: a `FakeProvider` whose credential check gives `ApiKey`, the
/// opt-in on (`set_api_key_fallback`: only that command turns it on), the
/// opt-in off through the full map (`set_provider_settings`) while a turn
/// runs and a delivery waits, and "Check again" (`list_providers` with a
/// refresh) when the login is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_api_key_route_through_the_commands_of_issue_3_2() {
    let settings = |on: bool| ProviderSettings {
        api_key_fallback: BTreeMap::from([(ProviderId::from(P_KEY), on)]),
    };
    let h = Harness::new();
    let key = h.fake(P_KEY);
    key.set_credential_state(CredentialState::ApiKey);
    let core = h.start().await;
    set_notification_settings_with(&core, notification_settings())
        .await
        .unwrap();
    // A full map cannot turn the opt-in on (issue #357).
    let refused = set_provider_settings_with(&core, settings(true))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Invalid, "{refused:?}");
    set_api_key_fallback_with(&core, ProviderId::from(P_KEY), true)
        .await
        .expect("the opt-in goes on");
    let spec = NewRoom {
        full_auto: false,
        name: "keyroom".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: h.repo.to_string_lossy().into_owned(),
        agents: vec![NewAgent {
            about: String::new(),
            name: "solo".to_owned(),
            role: "the solo".to_owned(),
            provider: ProviderId::from(P_KEY),
            model: None,
            effort: None,
            prompt: prompt_of("solo"),
            is_moderator: false,
            worktree: false,
            permission_preset: PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: None,
    };
    let (room, ids) = create(&core, spec).await;
    let solo = ids["solo"].clone();
    h.wait_state(&core, &room, "solo", MemberState::Idle).await;
    assert_eq!(key.creates(&solo).last().unwrap().route, Route::ApiKey);
    h.until("the route event", async || {
        route_changes(&h.sink(), &solo) == [Route::ApiKey]
    })
    .await;
    let key_notice = "\"keyroom\": \"solo\" now uses your API key";
    h.wait_notices(key_notice, 1).await;

    let task = h
        .running_turn(&core, &room, "solo", &solo, "the long task")
        .await;
    let before = prompts_of(key, &solo);
    tokio::time::timeout(WAIT, set_provider_settings_with(&core, settings(false)))
        .await
        .expect("the command returns while the turn runs")
        .expect("the opt-in goes off");
    let waiting = post(&core, &room, "solo", "the next task", false).await;
    key.release("key-1");
    h.wait_delivery(&core, &room, task, &solo, DeliveryState::Done)
        .await;
    h.wait_state(&core, &room, "solo", MemberState::Error).await;
    let error = member(&core, &room, "solo").await.error.unwrap();
    assert!(error.message.contains("Use my API key"), "{error:?}");
    assert_eq!(prompts_of(key, &solo), before, "no turn on the old driver");
    assert_eq!(
        delivery(&core, &room, waiting, &solo).await.state,
        DeliveryState::Pending
    );

    // "Check again" with the login back.
    key.set_credential_state(CredentialState::Subscription);
    key.set_ready_route(Some(Route::Subscription));
    list_providers_with(&core, true).await.unwrap();
    retry_member_with(&core, solo.clone()).await.unwrap();
    h.wait_delivery(&core, &room, waiting, &solo, DeliveryState::Done)
        .await;
    h.until("the route event of the subscription", async || {
        route_changes(&h.sink(), &solo) == [Route::ApiKey, Route::Subscription]
    })
    .await;
    assert_eq!(h.desktop.count(key_notice), 1, "{:?}", h.desktop.shown());
    h.shut_down(&core).await;
}
