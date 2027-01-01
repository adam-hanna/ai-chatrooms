//! Drivers: the adapters between the supervisor and the headless protocol of
//! each vendor CLI (PRD 6; `docs/design.md`, section 2.2).
//!
//! This file is the contract: the trait [`AgentDriver`], the trait
//! [`DriverFactory`] and their types. `fake.rs` is a scripted driver for tests.
//! `claude/` and `codex/` are the two real drivers. Provider-specific code
//! belongs in those directories. Model names never go in Rust source.
//!
//! Rules of the contract (design 2.2):
//!
//! - Events flow on one bounded channel (`mpsc::channel(256)`). The supervisor
//!   makes it and gives the sender to [`DriverFactory::create`]. The driver
//!   sends events in the order in which the CLI produced them, and awaits each
//!   `send`: no event is dropped.
//! - The supervisor drains events while a driver call is pending.
//! - Each started turn ends one time: after `TurnStarted`, one `TurnCompleted`
//!   or `Exited`. `Exited` is the last event of a driver.
//! - `start` and `resume` send `SessionReady` and return after the three checks
//!   of PRD 6.1.
//! - `prompt` returns when the CLI has the input, and returns `TurnRunning` if
//!   a turn runs.
//! - `TurnStarted` comes before the CLI can have the input of a prompt, and at
//!   the latest before the `Exited` that follows it. `prompt` returns
//!   `DriverError::Exited` only when no CLI got the input. The supervisor
//!   counts an attempt at an exit only when the turn began (issue #150).
//! - `shutdown` is graceful, has a limit, and is safe to call two times.
//! - The supervisor can drop the future of a call (a time limit, a shutdown).
//!   After that, the only valid call is `shutdown`, and `shutdown` must then
//!   stop each process that the driver started, also one that the dropped call
//!   started. `FakeDriver` records any other call as a violation.
//! - A driver logs CLI output only at debug level. `AgentEnv` and [`BusUrl`]
//!   print no value in `Debug`.
//!
//! M3 (`docs/design-m3.md`, section 5.1) adds `describe_session`,
//! `set_model(Option, Option)`, [`Decision::DenyAndStop`], the `key` and the
//! `note` of a permission request, [`DriverError::RestartNeeded`],
//! [`Capabilities::interrupt`] and [`DriverFactory::capabilities`]. The rules
//! of the contract:
//!
//! - **Permission requests.** The driver sends `PermissionRequest` while the
//!   turn of the request runs, and at most one event for each `id`. It sends
//!   `PermissionClosed { id }` when the request ends with no answer.
//!   `answer_permission` of an `id` that is not open returns `Ok` and writes
//!   nothing. No answer ever carries a rule that the CLI writes to a file
//!   (PRD 12).
//! - **`key`** is the canonical JSON text (keys sorted, no white space) of
//!   the tool and of the parts of the input that decide the action.
//! - **`compact(keep)`** returns when the CLI confirmed the compaction. The
//!   `Compacted { cause: Requested }` event comes before the return. The step
//!   is not a turn.
//! - **`set_model`** and **`set_permission_preset`** apply from the next
//!   turn, and are called only while no turn runs. `RestartNeeded` is not a
//!   failure. `None` is the default of the CLI.
//! - **`DenyAndStop`** denies the request and ends the turn as
//!   `Interrupted`. Only Stop turn uses it.
//! - **`interrupt`** with no running turn returns `Ok` and sends nothing.
//! - **`list_sessions(cwd)`** gives at most 50 sessions, newest first. The
//!   supervisor filters the sessions of the app.
//!
//! M4 (`docs/design-m4.md`, sections 5.4, 6.3 and 7.2) moves the data facts
//! of [`ProviderDescriptor`] to the catalog (`crate::catalog`), adds
//! [`ProviderDescriptor::key_variables`] and [`DriverContext::route`],
//! changes the return type of `list_models` to [`ModelList`], and adds
//! [`DriverEvent::InputsCancelled`] and [`DriverError::NotSteerable`]. The
//! rules of `steer` are in section 7.2 of that file.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Notify, mpsc};

use crate::cli_env::AgentEnv;
use crate::model::{
    CapabilityView, Effort, InputId, LaunchEnv, MemberId, PermissionId, PermissionPreset,
    ProjectFile, ProviderId, Route, SessionId, TurnId, UnixMillis,
};
pub use crate::model::{CompactionCause, CredentialState, RepoTrust, StopReason};
use crate::process::{
    IdentityCheck, ProcessError, ProcessFacts, ProcessIdentity, ProcessSpawner, platform,
};

pub mod claude;
pub mod codex;
pub mod fake;

/// The `_meta` of a bus tool in `tools/list` whose answer can be large
/// (issue #415): the keys with which a CLI raises its output limit for the
/// tool to `max_bytes` bytes of text. Only the drivers know the keys. The bus
/// server adds them, so a CLI gets them at each start and each resume, when
/// it lists the tools. Codex has no such key: its driver sends the limit in
/// the thread configuration.
pub fn large_result_tool_meta(max_bytes: usize) -> serde_json::Map<String, serde_json::Value> {
    claude::launch::large_result_tool_meta(max_bytes)
}

/// New (#431, R3; `docs/design-agent-identity.md`, section 8.2): the proxy
/// exceptions of an agent process, for `extra_env`. Both drivers use it. The
/// value is the union of the entries of the user's `NO_PROXY` and `no_proxy`
/// (in this order, each entry one time, with no space around it), then
/// `127.0.0.1` and `localhost` when they are not in it (a loopback name
/// with another letter case counts as in it). An empty or missing value
/// adds nothing. It gives one entry for each name, both with the same
/// value, so that a program that reads only one name sees the same list. On
/// a system where the two names are one variable (Windows) it gives one
/// entry. A value that is not UTF-8 is read in its lossy form. Never log the
/// values: they come from the environment of the user.
pub fn loopback_no_proxy(env: &AgentEnv) -> Vec<(String, String)> {
    let mut names: Vec<String> = Vec::new();
    for name in ["NO_PROXY", "no_proxy"] {
        let name = platform::normalize_env_name(name.into())
            .to_string_lossy()
            .into_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let mut entries: Vec<String> = Vec::new();
    for name in &names {
        let Some(value) = env.get(name) else {
            continue;
        };
        for entry in value.to_string_lossy().split(',') {
            let entry = entry.trim();
            if !entry.is_empty() && !entries.iter().any(|known| known == entry) {
                entries.push(entry.to_owned());
            }
        }
    }
    for host in ["127.0.0.1", "localhost"] {
        if !entries.iter().any(|known| known.eq_ignore_ascii_case(host)) {
            entries.push(host.to_owned());
        }
    }
    let value = entries.join(",");
    names
        .into_iter()
        .map(|name| (name, value.clone()))
        .collect()
}

/// The capacity of the event channel of one driver.
pub const EVENT_CHANNEL_CAPACITY: usize = 256;

/// The result of a driver call.
pub type DriverResult<T> = Result<T, DriverError>;

/// The driver of one member. Only the member actor of the supervisor calls it.
#[async_trait]
pub trait AgentDriver: Send {
    fn capabilities(&self) -> Capabilities;
    /// M4: the list with the mark of the fallback list (`docs/design-m4.md`,
    /// section 5.4).
    async fn list_models(&mut self) -> DriverResult<ModelList>;
    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId>;
    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()>;
    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>>;
    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId>;
    async fn steer(&mut self, input: TurnInput) -> DriverResult<()>;
    async fn interrupt(&mut self) -> DriverResult<()>;
    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()>;
    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()>;
    /// M3: `None` is the default of the CLI (`docs/design-m3.md`, section
    /// 10.1).
    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()>;
    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()>;
    async fn shutdown(&mut self) -> DriverResult<()>;
    /// M3: one session by its vendor ID, for a pasted ID (PRD F3).
    /// `UnknownSession` when the CLI does not know it. Starts no turn.
    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary>;
}

/// One for each provider. Lives as long as the core.
#[async_trait]
pub trait DriverFactory: Send + Sync {
    fn descriptor(&self) -> &ProviderDescriptor;
    /// The no-turn check of PRD 5 (d). `env` is the stripped environment,
    /// with no route variable, in step 1 of the route procedure. In step 5
    /// (`docs/design-m4.md`, section 6.3) it is the keyed environment of this
    /// provider: the stripped environment plus the variables of its
    /// `key_variables` from the probe result. Issue #361: the check starts
    /// its CLI through `spawner`, as a recorded child of `process/`
    /// (`cli_env::service::run_check`).
    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState;
    /// Makes the driver of one member. It starts no session.
    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>>;
    /// M3: the capabilities of each driver of this factory, with no process
    /// (for the UI and the supervisor).
    fn capabilities(&self) -> Capabilities;
}

/// The static code facts about one provider. `cli_env` reads them: it knows
/// no provider by name. M4: the display name, the executable name and the
/// login command are data of the catalog (`crate::catalog`,
/// `docs/design-m4.md`, section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub id: ProviderId,
    pub version_args: &'static [&'static str],
    pub help_args: &'static [&'static str],
    /// Each flag that the driver passes.
    pub required_flags: &'static [&'static str],
    /// Flags that work, but are not in `--help` (PRD 13).
    pub undeclared_flags: &'static [&'static str],
    /// `docs/drivers.md`, "Variables to remove".
    pub route_variables: &'static [&'static str],
    /// M4: the route variables that carry an API key of this provider and
    /// that the app keeps on the API-key route (`docs/design-m4.md`, section
    /// 6.3). Each one is also in `route_variables`.
    pub key_variables: &'static [&'static str],
    /// Issue #370: the files and folders in the root of a repository that
    /// the CLI loads only when the repository is trusted
    /// ([`LaunchConfig::repo_trust`]). The core checks only that they exist,
    /// for the UI (`docs/design-m4.md`, section 20.4).
    pub project_files: &'static [ProjectFile],
}

/// What the factory gives the driver of one member.
pub struct DriverContext {
    pub member: MemberId,
    /// The full path of the CLI, from `cli_env`.
    pub executable: PathBuf,
    /// The environment of agent processes (`docs/design.md`, section 6). M4:
    /// the supervisor takes it from `ReadyProvider`, never from
    /// `ProviderService::env()` (`docs/design-m4.md`, section 6.3).
    pub env: Arc<AgentEnv>,
    /// Starts each child process (`docs/design.md`, section 4.5).
    pub spawner: Arc<dyn ProcessSpawner>,
    /// Owned by the app, one for each member, in the scratch root of the
    /// core (mode 0700, `docs/design.md`, section 4.4).
    pub scratch_dir: PathBuf,
    /// The sender of the event channel. The supervisor holds the receiver.
    pub events: mpsc::Sender<DriverEvent>,
    /// M4: the route that `ProviderService::ready` chose. The positive route
    /// check of the driver compares the route of the CLI with it
    /// (`docs/design-m4.md`, sections 6.3 and 6.4).
    pub route: Route,
}

impl fmt::Debug for DriverContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriverContext")
            .field("member", &self.member)
            .field("executable", &self.executable)
            .field("env", &self.env)
            .field("scratch_dir", &self.scratch_dir)
            .field("route", &self.route)
            .finish_non_exhaustive()
    }
}

/// The launch settings of one member. A driver sends all of them on each
/// `start` and each `resume` (PRD 6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfig {
    pub launch_env: LaunchEnv,
    pub cwd: PathBuf,
    /// `None`: the default of the CLI.
    pub model: Option<String>,
    /// `None`: the default of the CLI.
    pub effort: Option<Effort>,
    /// The protocol card, the room brief and the agent prompt.
    pub instructions: String,
    /// Holds the member token.
    pub bus_url: BusUrl,
    pub permission_preset: PermissionPreset,
    /// Issue #370: whether the CLI loads the settings files of the
    /// repository. The supervisor reads the record of the app at each launch
    /// (`docs/design-m4.md`, section 20.3).
    pub repo_trust: RepoTrust,
}

/// One turn input. The supervisor makes the ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInput {
    pub id: InputId,
    pub text: String,
}

/// What a driver can do (PRD 6.1). The UI hides each control that the driver
/// does not support.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub resume: bool,
    pub list_sessions: bool,
    pub steer: bool,
    pub compact: bool,
    /// `false`: `compact` accepts no keep text.
    pub compact_keep: bool,
    pub set_model_live: bool,
    /// The levels that the driver can map.
    pub effort_levels: Vec<Effort>,
    pub reports_context_usage: bool,
    pub permission_requests: bool,
    /// M3: `interrupt` stops a running turn.
    pub interrupt: bool,
}

impl Capabilities {
    /// The view of the UI (`ProviderStatus.capabilities`).
    pub fn view(&self) -> CapabilityView {
        CapabilityView {
            compact: self.compact,
            compact_keep: self.compact_keep,
            set_model_live: self.set_model_live,
            context_usage: self.reports_context_usage,
            permission_requests: self.permission_requests,
            list_sessions: self.list_sessions,
            interrupt: self.interrupt,
            steer: self.steer,
        }
    }
}

/// One model of `list_models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// The value for `LaunchConfig.model` and `set_model`.
    pub id: String,
    pub display_name: String,
    pub is_default: bool,
    /// Empty: the model has no effort setting.
    pub effort_levels: Vec<Effort>,
}

/// M4: the answer of `list_models` (`docs/design-m4.md`, section 7.2).
/// `from_fallback`: the models come from the catalog, because the CLI list
/// could not be read (section 5.2). Only the Claude driver sets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelList {
    pub models: Vec<ModelInfo>,
    pub from_fallback: bool,
}

/// One session of `list_sessions` (M2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: SessionId,
    pub first_prompt: String,
    pub cwd: PathBuf,
    pub last_active: UnixMillis,
}

/// The answer to a permission request (M3).
#[derive(Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// `reason` goes to the agent.
    Deny {
        reason: Option<String>,
    },
    /// Deny the request and stop the turn in one answer
    /// (`docs/design-m3.md`, section 10.2). Only Stop turn uses it.
    DenyAndStop,
}

impl fmt::Debug for Decision {
    /// No reason: it is text of the human.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Allow => f.write_str("Allow"),
            Self::Deny { reason } => f
                .debug_struct("Deny")
                .field("reason", &reason.as_ref().map(|text| text.len()))
                .finish(),
            Self::DenyAndStop => f.write_str("DenyAndStop"),
        }
    }
}

/// The kind of a [`DriverEvent::Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    LoginNeeded,
    /// The driver could not read the output of the running turn, and stopped
    /// the process to recover it (issue #170). The turn ends `Failed`, and
    /// `Exited` follows. The supervisor sends the input of the turn again in
    /// the same session, with a note that the output of the earlier turn was
    /// lost (PRD 7.4). Always `recoverable: false`.
    OutputLost,
    Other,
    /// M2: the turn failed on a rate or usage limit of the provider
    /// (`docs/design-m2.md`, section 6.5). The driver sends it before the
    /// `TurnCompleted { Failed }` of the turn, with `recoverable: false`.
    /// `resets_at`: the reset time, when the CLI gives one.
    RateLimited {
        resets_at: Option<UnixMillis>,
    },
    /// M4 (#371): on the API-key route, the provider refused the key (an
    /// invalid or revoked key), or it accepted the key and its account
    /// cannot pay (no credit, no quota). No automatic retry. The driver
    /// fills `message` with the cause that the CLI output shows, and never
    /// with a part of the key. Always `recoverable: false`. The member stops
    /// with `MemberErrorKind::ApiKeyRefused`, and its messages wait.
    ApiKeyRefused,
    /// M5 (`docs/design-m5.md`, section 18): this member started a helper
    /// agent although the app turned them off, so the app stopped the
    /// process of the provider. The driver sends it with `recoverable:
    /// false` and the text of section 18, and sends no `Exited` after it.
    /// The supervisor returns the inputs of the open turn with no attempt and
    /// puts the member in `error` (`MemberErrorKind::Other`) until Retry.
    HelperAgentStarted,
}

impl ErrorKind {
    /// M4 (#371): an error of the credential of the session (a login or the
    /// API key), not of one turn. It belongs to the session: it also counts
    /// after the end of its turn.
    pub fn is_credential(&self) -> bool {
        matches!(self, Self::LoginNeeded | Self::ApiKeyRefused)
    }
}

/// #459, issue 5 (b) (`docs/design-agent-view.md`, section 12): the most
/// steps of one [`DriverEvent::Plan`]. A driver keeps the first steps.
pub const MAX_PLAN_STEPS: usize = 50;

/// #459, issue 5 (b): the most bytes of the text of one plan step and of the
/// explanation of a plan. A driver redacts the text, then cuts it.
pub const MAX_PLAN_TEXT_BYTES: usize = 1024;

/// #459, issue 5 (c): the most bytes of the text of one
/// [`DriverEvent::SubagentText`]. A driver redacts the text, then cuts it.
pub const MAX_SUBAGENT_TEXT_BYTES: usize = 16 * 1024;

/// #490: the most bytes of a [`DriverEvent::ToolResult`] summary, besides
/// the mark of a cut ([`cut_tool_result`]).
pub const MAX_TOOL_RESULT_BYTES: usize = 256 * 1024;

/// #490: the most bytes of the mark that [`cut_tool_result`] adds.
pub const TOOL_RESULT_MARK_BYTES: usize = 64;

/// #490: the summary of a tool result: `text`, or its first
/// [`MAX_TOOL_RESULT_BYTES`] at a character boundary and then a line that
/// tells how many bytes are not in it. `missing`: the bytes of the result
/// after `text` that the driver did not keep. The caller redacts `text`
/// first, so that a cut never leaves a part of a token.
pub fn cut_tool_result(mut text: String, missing: usize) -> String {
    let mut end = text.len().min(MAX_TOOL_RESULT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let missing = missing.saturating_add(text.len() - end);
    if missing == 0 {
        return text;
    }
    text.truncate(end);
    text.push_str(&format!("\n[{missing} more bytes]"));
    text.shrink_to_fit();
    text
}

/// #459, issue 5 (b): the state of one step of a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

impl PlanStatus {
    /// The text of the status in the payload of a `plan` row.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

/// #459, issue 5 (b): one step of a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub step: String,
    pub status: PlanStatus,
}

/// An event of a driver, in the order in which the CLI produced it.
/// A permission request of the CLI (`docs/design-m3.md`, section 5.1).
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub tool: String,
    /// The exact input, for the tray.
    pub input: serde_json::Value,
    /// The match key of an "Always allow" rule (section 7.2).
    pub key: String,
    /// A warning for the tray, in the words of the driver.
    pub note: Option<String>,
    /// #499 (`docs/design-always-allow.md`, section 7): the facts of a shell
    /// command request, for the wide "Always allow" rules. `None` for a
    /// request that is not a shell command.
    pub shell: Option<ShellRequest>,
}

/// #499: the facts of a shell command request that the driver read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRequest {
    /// The line that the shell runs, when the driver read it with certainty
    /// from the request: the true command, not a wrapper of the CLI. `None`:
    /// the request offers only the exact rule.
    pub line: Option<String>,
    /// After Allow, the command runs with no sandbox.
    pub unsandboxed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DriverEvent {
    SessionReady {
        session_id: SessionId,
        route: Route,
    },
    TurnStarted {
        turn_id: TurnId,
    },
    TextDelta {
        text: String,
    },
    /// #490 (`docs/design-agent-view.md`, section 4.6): text of the thinking
    /// summary that the vendor makes of the thinking of the agent. `text` is
    /// never empty. `new_part`: a new part starts (a new block or a new
    /// summary part), so the supervisor puts a blank line before it when it
    /// joins it to an earlier part. The supervisor joins the text and writes
    /// a `thinking` row. It is for the user only: never a part of a handoff
    /// note, of `read_turns` or of a message, and never in a log above debug.
    /// A driver never gives the thinking of a subagent.
    ThinkingDelta {
        text: String,
        new_part: bool,
    },
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        id: String,
        ok: bool,
        summary: String,
    },
    /// M3 (`docs/design-m3.md`, section 5.1). The request is in a box, so
    /// that its fields do not make each event larger (the memory bounds of
    /// the queue and of one line).
    PermissionRequest(Box<PermissionRequest>),
    /// M3.
    PermissionClosed {
        id: PermissionId,
    },
    Usage {
        context_tokens: u64,
        context_window: Option<u64>,
        input: u64,
        output: u64,
    },
    TurnCompleted {
        turn_id: TurnId,
        stop: StopReason,
        inputs: Vec<InputId>,
    },
    Compacted {
        cause: CompactionCause,
        before_tokens: Option<u64>,
    },
    Error {
        message: String,
        kind: ErrorKind,
        recoverable: bool,
    },
    Exited {
        code: Option<i32>,
    },
    /// M4: steered inputs that the CLI dropped or refused before the model
    /// got them: the interrupt with `cancel_queued` (Claude), an error result
    /// of `turn/steer`, or a steer with no `userMessage` item at the end of
    /// its turn (Codex) (`docs/design-m4.md`, section 7.3). The supervisor
    /// returns them to `pending` with no attempt.
    InputsCancelled {
        inputs: Vec<InputId>,
    },
    /// M5 (`docs/design-m5.md`, section 18). The app stopped the process of
    /// this driver on purpose, for a cause in another member. It is not an
    /// error of this member. It is the last event of the driver, as `Exited`
    /// is, and the driver sends no `Exited` for this stop. Send it before a
    /// pending call returns an error: the supervisor counts no attempt and
    /// uses no automatic restart for it, and starts the member again on the
    /// normal path of a start.
    StoppedByApp,
    /// #459, issue 5 (b) (`docs/design-agent-view.md`, section 12): the plan
    /// of the agent, whole, each time that the agent changes it. At most
    /// [`MAX_PLAN_STEPS`] steps, and each text at most
    /// [`MAX_PLAN_TEXT_BYTES`]. The supervisor writes a `plan` row.
    Plan {
        explanation: Option<String>,
        steps: Vec<PlanStep>,
    },
    /// #459, issue 5 (c): text of a subagent of the agent. `parent` is the
    /// ID of the tool call that started the subagent. It is not live
    /// activity, not a part of the live tail and never a part of a handoff
    /// note. The supervisor joins it and writes a `text` row with `parent`.
    SubagentText {
        parent: String,
        text: String,
    },
}

/// An error of a driver call.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("the driver does not support {0}")]
    Unsupported(&'static str),
    #[error("login needed: {0}")]
    LoginNeeded(String),
    #[error("start check failed: {check}: {message}")]
    StartCheck { check: StartCheck, message: String },
    #[error("configuration not valid: {0}")]
    InvalidConfig(String),
    #[error("no session")]
    NoSession,
    #[error("unknown session {0}")]
    UnknownSession(String),
    #[error("a turn runs")]
    TurnRunning,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("the CLI did not answer in {0:?}")]
    Timeout(Duration),
    #[error("the process exited (code {code:?})")]
    Exited { code: Option<i32> },
    #[error("process error: {0}")]
    Process(#[from] ProcessError),
    /// M3: the change is valid, but this process cannot apply it. The
    /// supervisor resumes the session in a new process with the new
    /// `LaunchConfig` (`docs/design-m3.md`, section 10.1).
    #[error("the change needs a restart of the process: {0}")]
    RestartNeeded(&'static str),
    /// #308: another process of the CLI still has the session open, so this
    /// process cannot resume it now. The text is for the user and holds no
    /// session ID. The supervisor sets the member `error` (`SessionBusy`);
    /// Retry resumes the same session again (`docs/design-m3.md`, section
    /// 9.3).
    #[error("the session is busy: {0}")]
    SessionBusy(String),
    /// M4: the driver knows before the write that no turn can take the
    /// steer: no running turn, a step of the driver (a compaction), or a turn
    /// that is ending. Nothing reached the CLI. Not a failure of the member.
    /// A refusal of the CLI after the write is `InputsCancelled`
    /// (`docs/design-m4.md`, section 7.2).
    #[error("no turn can take the steered input: {0}")]
    NotSteerable(&'static str),
}

impl DriverError {
    /// The name of the variant, with no text of the error. A log line above
    /// debug uses it: the text of an error can hold the text of a CLI
    /// (`docs/drivers.md`, "Never log").
    pub fn variant_name(&self) -> &'static str {
        match self {
            Self::Unsupported(_) => "Unsupported",
            Self::LoginNeeded(_) => "LoginNeeded",
            Self::StartCheck { .. } => "StartCheck",
            Self::InvalidConfig(_) => "InvalidConfig",
            Self::NoSession => "NoSession",
            Self::UnknownSession(_) => "UnknownSession",
            Self::TurnRunning => "TurnRunning",
            Self::Protocol(_) => "Protocol",
            Self::Timeout(_) => "Timeout",
            Self::Exited { .. } => "Exited",
            Self::Process(_) => "Process",
            Self::RestartNeeded(_) => "RestartNeeded",
            Self::SessionBusy(_) => "SessionBusy",
            Self::NotSteerable(_) => "NotSteerable",
        }
    }
}

/// The checks that `start` and `resume` do before `SessionReady` (PRD 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartCheck {
    /// The positive route check of PRD 5 (d).
    Route,
    /// The bus MCP server is connected.
    BusConnection,
    /// Only the bus MCP server started.
    McpIsolation,
}

impl fmt::Display for StartCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Route => "route",
            Self::BusConnection => "bus connection",
            Self::McpIsolation => "MCP isolation",
        })
    }
}

/// A URL that holds a member token, with its bind slot (#431;
/// `docs/design-agent-identity.md`, sections 7.2 and 9.1). `Debug` and
/// `Display` print `<bus url>`. It never goes in the arguments of a process
/// or in a log (PRD 9, PRD 12). `PartialEq` and `Eq` compare the URL only, so
/// `LaunchConfig` keeps `#[derive(Debug, Clone, PartialEq, Eq)]`. A clone
/// shares the slot.
#[derive(Clone)]
pub struct BusUrl {
    url: String,
    slot: Arc<BusPeer>,
}

impl BusUrl {
    /// Wraps a URL, with a new slot that the bus never sees. Tests only: in
    /// the product, `TokenTable::issue` is the only maker of a `BusUrl`
    /// ([`BusUrl::with_peer`]), so each slot that a driver binds is the slot
    /// of a token.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(url: String) -> Self {
        Self::with_peer(url, Arc::new(BusPeer::default()))
    }

    /// New (#431): wraps a URL with the slot that the token table keeps.
    pub(crate) fn with_peer(url: String, slot: Arc<BusPeer>) -> Self {
        Self { url, slot }
    }

    /// The URL itself. Use it only to give it to the CLI.
    pub fn expose(&self) -> &str {
        &self.url
    }

    /// New (#431): the slot that the driver binds.
    pub fn peer(&self) -> &BusPeer {
        &self.slot
    }
}

impl PartialEq for BusUrl {
    fn eq(&self, other: &Self) -> bool {
        self.url == other.url
    }
}

impl Eq for BusUrl {}

impl fmt::Debug for BusUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<bus url>")
    }
}

impl fmt::Display for BusUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<bus url>")
    }
}

/// New (#431): the process that a [`PeerProcess`] accepts now
/// (`docs/design-agent-identity.md`, section 7.1, "The bound process").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerState {
    /// Not sealed, and nothing learned: the leader or one direct child of
    /// the leader can pass, and the first one that passes is learned.
    Learning,
    /// Only this process passes: the learned identity, or the leader after a
    /// seal with nothing learned.
    Bound(ProcessIdentity),
}

/// The learned identity and the seal: one state behind one lock
/// (`docs/design-agent-identity.md`, section 7.2, "One atomic state").
#[derive(Debug, Default)]
struct LearnState {
    learned: Option<ProcessIdentity>,
    sealed: bool,
}

impl LearnState {
    /// The process that passes now.
    fn peer_state(&self, leader: ProcessIdentity) -> PeerState {
        match (self.learned, self.sealed) {
            (Some(learned), _) => PeerState::Bound(learned),
            (None, true) => PeerState::Bound(leader),
            (None, false) => PeerState::Learning,
        }
    }

    /// The processes that can pass now, from the snapshot `all`.
    fn candidates(&self, leader: ProcessIdentity, all: &[ProcessFacts]) -> Vec<ProcessIdentity> {
        match self.peer_state(leader) {
            PeerState::Bound(identity) => vec![identity],
            PeerState::Learning => {
                if !all.iter().any(|facts| facts.identity() == leader) {
                    return Vec::new();
                }
                let children = all
                    .iter()
                    .filter(|facts| platform::is_child_of(facts, &leader))
                    .map(ProcessFacts::identity);
                std::iter::once(leader).chain(children).collect()
            }
        }
    }

    /// The whole learn step: the read of the state, the check of `owner` and
    /// the write. The caller holds the one guard of the state for this call.
    fn learn(
        &mut self,
        leader: ProcessIdentity,
        owner: ProcessIdentity,
        all: &[ProcessFacts],
    ) -> bool {
        if !self.candidates(leader, all).contains(&owner) {
            return false;
        }
        if self.learned.is_none() && !self.sealed {
            self.learned = Some(owner);
        }
        true
    }
}

/// New (#431): the record of one started CLI process
/// (`docs/design-agent-identity.md`, section 7.2). It identifies a process by
/// its pid and its start time only, never by the path or the image of its
/// program: an npm launcher can replace itself with the native program at
/// the same pid (`docs/drivers.md`, "The npm launcher of Codex and O3").
/// `Debug` shows the leader and the state: the CLI process of the member
/// itself, no token and no URL.
#[derive(Debug)]
pub struct PeerProcess {
    leader: ProcessIdentity,
    state: Mutex<LearnState>,
}

impl PeerProcess {
    /// A process that `process/` started.
    pub fn new(leader: ProcessIdentity) -> Arc<Self> {
        Arc::new(Self {
            leader,
            state: Mutex::new(LearnState::default()),
        })
    }

    /// The test process. Tests and the `FakeDriver` only. If the OS does not
    /// give the start time of the test process, the identity has the start
    /// time 0: each check of it then fails (fail closed).
    #[cfg(any(test, feature = "test-support"))]
    pub fn own_process() -> Arc<Self> {
        let pid = std::process::id();
        let leader = platform::facts(pid).map_or(
            ProcessIdentity {
                pid,
                started_at_us: 0,
            },
            |facts| facts.identity(),
        );
        Self::new(leader)
    }

    fn lock(&self) -> MutexGuard<'_, LearnState> {
        // Each change is one assignment of a field, so a panic while the lock
        // is held cannot leave a half-written state.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The identity of the process that `process/` started.
    pub fn leader(&self) -> ProcessIdentity {
        self.leader
    }

    /// The process that passes now.
    pub fn state(&self) -> PeerState {
        self.lock().peer_state(self.leader)
    }

    /// `true` after [`PeerProcess::seal`].
    pub fn is_sealed(&self) -> bool {
        self.lock().sealed
    }

    /// The processes that can pass now, from one read of the process table
    /// (`platform::all_processes`): the bound identity (section 7.1, "The
    /// bound process"), or, while the state is [`PeerState::Learning`], the
    /// leader and each direct child of the leader (`platform::is_child_of`).
    /// While learning, empty when `all` does not hold the leader with its
    /// start time. The bus gives this list to the lookup of the owner.
    pub fn candidates(&self, all: &[ProcessFacts]) -> Vec<ProcessIdentity> {
        self.lock().candidates(self.leader, all)
    }

    /// The learn step for the owner of one connection, in one step under the
    /// lock (`docs/design-agent-identity.md`, section 7.2). An `owner` that
    /// [`PeerProcess::candidates`] of `all` does not hold gives `false` and
    /// sets nothing. Else, while nothing is learned and the state is not
    /// sealed, `owner` becomes the learned identity. Returns `true` when
    /// `owner` is the bound process after that step. Thus of two owners that
    /// learn at the same time, exactly one gets `true`. After the seal this
    /// sets nothing.
    pub fn learn(&self, owner: ProcessIdentity, all: &[ProcessFacts]) -> bool {
        self.lock().learn(self.leader, owner, all)
    }

    /// Ends the learn step. The driver calls it when the start check passed.
    /// A second call changes nothing.
    pub fn seal(&self) {
        self.lock().sealed = true;
    }
}

/// The state of a [`BusPeer`] behind its lock.
#[derive(Debug, Default)]
struct SlotState {
    process: Option<Arc<PeerProcess>>,
    refused: bool,
}

/// New (#431): the bind slot of one token (`docs/design-agent-identity.md`,
/// section 7.2). `Debug` shows the bound process and the mark, no token and
/// no URL.
#[derive(Debug, Default)]
pub struct BusPeer {
    state: Mutex<SlotState>,
    bound: Notify,
}

impl BusPeer {
    fn lock(&self) -> MutexGuard<'_, SlotState> {
        // Each change is one assignment of a field.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Binds the token to `process`. A slot that holds another process takes
    /// the new one only when the leader of the old one is gone
    /// (`platform::check` is not `Same`: also when its pid now belongs to
    /// another process). A new bind clears the mark of
    /// [`BusPeer::mark_refused`]. A bind of the process that the slot holds
    /// already changes nothing.
    ///
    /// # Errors
    ///
    /// `DriverError::Protocol` when the slot holds another live process.
    /// Then the slot keeps it.
    pub fn bind(&self, process: Arc<PeerProcess>) -> DriverResult<()> {
        {
            let mut state = self.lock();
            if let Some(old) = &state.process {
                if Arc::ptr_eq(old, &process) {
                    return Ok(());
                }
                // A short read of the OS under the lock, so that the check
                // and the change are one step. No `await` here.
                if platform::check(&old.leader) == IdentityCheck::Same {
                    return Err(DriverError::Protocol(
                        "the bus token is bound to another live process".to_owned(),
                    ));
                }
            }
            state.process = Some(process);
            state.refused = false;
        }
        self.bound.notify_waiters();
        Ok(())
    }

    /// The bound process, if any.
    pub fn bound(&self) -> Option<Arc<PeerProcess>> {
        self.lock().process.clone()
    }

    /// Waits until `deadline` (tokio time) at the latest for a bind. The bus
    /// calls it with one deadline for the wait for a place and the wait for
    /// the bind together (`docs/design-agent-identity.md`, section 7.1, step
    /// 3; issue #563): no wait with no limit exists. `None` when no bind came
    /// before the deadline.
    pub async fn wait_bound(&self, deadline: tokio::time::Instant) -> Option<Arc<PeerProcess>> {
        loop {
            let notified = self.bound.notified();
            tokio::pin!(notified);
            // Register before the read, so that a bind between the read and
            // the wait is not lost.
            notified.as_mut().enable();
            if let Some(process) = self.bound() {
                return Some(process);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.bound();
            }
        }
    }

    /// New (#431): the bus refused a connection of the class "in the tree"
    /// or "unknown" for this token (`docs/design-agent-identity.md`, section
    /// 7.5). The bus calls it.
    pub fn mark_refused(&self) {
        self.lock().refused = true;
    }

    /// True after [`BusPeer::mark_refused`] and before the next bind. The
    /// driver reads it to name the cause in a bus error.
    pub fn refused(&self) -> bool {
        self.lock().refused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:4100/mcp/0123456789abcdef";

    fn env_of(vars: &[(&str, &str)]) -> AgentEnv {
        AgentEnv::from_vars(
            vars.iter()
                .map(|(name, value)| {
                    (
                        platform::normalize_env_name((*name).into()),
                        (*value).into(),
                    )
                })
                .collect(),
        )
    }

    /// The names that the system tells apart: two on Unix, one on Windows.
    fn proxy_names() -> Vec<String> {
        let mut names = vec!["NO_PROXY".to_owned()];
        let lower = platform::normalize_env_name("no_proxy".into())
            .to_string_lossy()
            .into_owned();
        if !names.contains(&lower) {
            names.push(lower);
        }
        names
    }

    /// The one value of [`loopback_no_proxy`], and a check that each name
    /// has it.
    fn no_proxy_value(env: &AgentEnv) -> String {
        let set = loopback_no_proxy(env);
        let names: Vec<String> = set.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, proxy_names());
        let value = set[0].1.clone();
        assert!(set.iter().all(|(_, each)| *each == value), "{set:?}");
        value
    }

    /// #431, R3 (design section 8.2): with no value, only the loopback
    /// names; an empty value adds nothing.
    #[test]
    fn no_proxy_with_no_value_of_the_user_holds_the_loopback_names() {
        assert_eq!(no_proxy_value(&env_of(&[])), "127.0.0.1,localhost");
        assert_eq!(
            no_proxy_value(&env_of(&[("NO_PROXY", ""), ("no_proxy", " , ")])),
            "127.0.0.1,localhost"
        );
    }

    /// The union of the two values of the user, in their order, each entry
    /// one time, then the loopback names that are not in it.
    #[test]
    fn no_proxy_keeps_each_value_of_the_user() {
        let value = no_proxy_value(&env_of(&[
            ("NO_PROXY", "corp.example, .internal"),
            ("no_proxy", ".internal,10.0.0.0/8"),
        ]));
        if proxy_names().len() == 2 {
            assert_eq!(
                value,
                "corp.example,.internal,10.0.0.0/8,127.0.0.1,localhost"
            );
        } else {
            // One variable: the later value of the map wins in the test env.
            assert!(value.ends_with("127.0.0.1,localhost"), "{value}");
        }
        // Only the lower-case name, and a loopback name that is there.
        let value = no_proxy_value(&env_of(&[("no_proxy", "LOCALHOST,example.org")]));
        assert_eq!(value, "LOCALHOST,example.org,127.0.0.1");
        let value = no_proxy_value(&env_of(&[("NO_PROXY", "127.0.0.1")]));
        assert_eq!(value, "127.0.0.1,localhost");
    }

    #[test]
    fn debug_and_display_of_bus_url_hold_no_value() {
        let url = BusUrl::new(URL.to_owned());
        for text in [format!("{url:?}"), format!("{url}"), format!("{url:#?}")] {
            assert_eq!(text, "<bus url>");
        }
        assert_eq!(url.expose(), URL);
    }

    #[test]
    fn debug_of_launch_config_holds_no_token() {
        let cfg = LaunchConfig {
            launch_env: LaunchEnv::Native,
            cwd: "/repo".into(),
            model: None,
            effort: None,
            instructions: String::new(),
            bus_url: BusUrl::new(URL.to_owned()),
            permission_preset: PermissionPreset::FullAuto,
            repo_trust: RepoTrust::NotTrusted,
        };
        let text = format!("{cfg:?}");
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert!(text.contains("<bus url>"), "{text}");
    }

    #[test]
    fn the_driver_error_texts_name_the_check() {
        let error = DriverError::StartCheck {
            check: StartCheck::McpIsolation,
            message: "two servers".into(),
        };
        assert_eq!(
            error.to_string(),
            "start check failed: MCP isolation: two servers"
        );
    }

    /// #431: `PartialEq` compares the URL only, a clone shares the slot, and
    /// `Debug` of the slot and of the process holds no URL.
    #[test]
    fn bus_url_compares_the_url_only_and_a_clone_shares_the_slot() {
        let first = BusUrl::new(URL.to_owned());
        let second = BusUrl::new(URL.to_owned());
        assert_eq!(first, second, "two slots, one URL: equal");
        assert!(!std::ptr::eq(first.peer(), second.peer()));
        assert_ne!(first, BusUrl::new(format!("{URL}0")));
        let clone = first.clone();
        assert!(std::ptr::eq(first.peer(), clone.peer()));
        first.peer().bind(PeerProcess::own_process()).unwrap();
        first.peer().mark_refused();
        for text in [
            format!("{first:?}"),
            format!("{:?}", first.peer()),
            format!("{:#?}", first.peer()),
            format!("{:?}", first.peer().bound().unwrap()),
        ] {
            assert!(!text.contains("0123456789abcdef"), "{text}");
            assert!(!text.contains("127.0.0.1"), "{text}");
        }
    }

    /// The test process: a leader that is alive.
    fn live() -> Arc<PeerProcess> {
        let process = PeerProcess::own_process();
        assert_eq!(platform::check(&process.leader()), IdentityCheck::Same);
        process
    }

    /// A leader that is gone: no process has this pid.
    fn gone() -> Arc<PeerProcess> {
        let leader = ProcessIdentity {
            pid: 0x7fff_fff0,
            started_at_us: 1,
        };
        assert_eq!(platform::check(&leader), IdentityCheck::Gone);
        PeerProcess::new(leader)
    }

    /// A leader whose pid belongs to another process now: the pid of the
    /// test process with another start time.
    fn reused() -> Arc<PeerProcess> {
        let own = PeerProcess::own_process().leader();
        let leader = ProcessIdentity {
            pid: own.pid,
            started_at_us: own.started_at_us - 1,
        };
        assert_eq!(platform::check(&leader), IdentityCheck::Reused);
        PeerProcess::new(leader)
    }

    /// A synthetic identity: the start time grows with the pid, so a higher
    /// pid started later.
    fn identity(pid: u32) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            started_at_us: 1_000 + i64::from(pid),
        }
    }

    fn facts(pid: u32, ppid: u32) -> ProcessFacts {
        ProcessFacts {
            pid,
            ppid,
            pgid: pid,
            started_at_us: identity(pid).started_at_us,
        }
    }

    /// The leader of the learn tests.
    const LEADER: u32 = 10;
    /// Direct children of the leader.
    const CHILDREN: [u32; 8] = [11, 12, 13, 14, 15, 16, 17, 18];
    /// A process with another parent.
    const UNRELATED: u32 = 500;
    /// A child of the first child.
    const GRANDCHILD: u32 = 600;
    /// The parent pid is the leader, but it started before the leader.
    const OLDER_CHILD: u32 = 9;

    /// A synthetic snapshot of the process table for the learn tests.
    fn table() -> Vec<ProcessFacts> {
        let mut all = vec![facts(1, 0), facts(LEADER, 1)];
        all.extend(CHILDREN.iter().map(|pid| facts(*pid, LEADER)));
        all.push(facts(UNRELATED, 1));
        all.push(facts(GRANDCHILD, CHILDREN[0]));
        all.push(facts(OLDER_CHILD, LEADER));
        all
    }

    #[test]
    fn one_bind_holds_the_process() {
        let slot = BusPeer::default();
        assert!(slot.bound().is_none());
        let process = live();
        slot.bind(Arc::clone(&process)).unwrap();
        assert!(Arc::ptr_eq(&slot.bound().unwrap(), &process));
        // A bind of the same process again changes nothing.
        slot.bind(Arc::clone(&process)).unwrap();
        assert!(Arc::ptr_eq(&slot.bound().unwrap(), &process));
    }

    #[test]
    fn a_second_bind_while_the_first_leader_lives_is_refused() {
        let slot = BusPeer::default();
        let first = live();
        slot.bind(Arc::clone(&first)).unwrap();
        // Another record, also one of the same live process.
        for second in [gone(), live()] {
            let error = slot.bind(second).unwrap_err();
            assert!(matches!(error, DriverError::Protocol(_)), "{error:?}");
            assert!(
                Arc::ptr_eq(&slot.bound().unwrap(), &first),
                "the first holds"
            );
        }
    }

    #[test]
    fn a_second_bind_after_the_first_leader_is_gone_or_reused_is_accepted() {
        for first in [gone(), reused()] {
            let slot = BusPeer::default();
            slot.bind(first).unwrap();
            let second = live();
            slot.bind(Arc::clone(&second)).unwrap();
            assert!(Arc::ptr_eq(&slot.bound().unwrap(), &second));
        }
    }

    #[test]
    fn refused_is_true_after_the_mark_and_false_after_the_next_bind() {
        let slot = BusPeer::default();
        assert!(!slot.refused());
        slot.mark_refused();
        assert!(slot.refused());
        slot.bind(gone()).unwrap();
        assert!(!slot.refused(), "a bind clears the mark");
        slot.mark_refused();
        assert!(slot.refused());
        slot.bind(live()).unwrap();
        assert!(!slot.refused(), "the next bind clears the mark");
        // A refused bind is no bind: the mark stays.
        slot.mark_refused();
        assert!(slot.bind(live()).is_err());
        assert!(slot.refused());
        // A bind of the process that the slot holds already is no new bind:
        // the mark stays.
        let fresh = BusPeer::default();
        let process = live();
        fresh.bind(Arc::clone(&process)).unwrap();
        fresh.mark_refused();
        fresh.bind(Arc::clone(&process)).unwrap();
        assert!(fresh.refused(), "a bind of the same Arc keeps the mark");
        assert!(Arc::ptr_eq(&fresh.bound().unwrap(), &process));
    }

    #[test]
    fn the_candidates_are_the_leader_and_its_direct_children_until_the_bind() {
        let all = table();
        let process = PeerProcess::new(identity(LEADER));
        let mut expected = vec![identity(LEADER)];
        expected.extend(CHILDREN.iter().map(|pid| identity(*pid)));
        assert_eq!(process.candidates(&all), expected);
        // No leader in the snapshot, or the leader with another start time.
        let no_leader: Vec<ProcessFacts> = all
            .iter()
            .copied()
            .filter(|facts| facts.pid != LEADER)
            .collect();
        assert!(process.candidates(&no_leader).is_empty());
        let reused: Vec<ProcessFacts> = all
            .iter()
            .map(|facts| ProcessFacts {
                started_at_us: if facts.pid == LEADER {
                    facts.started_at_us - 1
                } else {
                    facts.started_at_us
                },
                ..*facts
            })
            .collect();
        assert!(process.candidates(&reused).is_empty());
        // After the learn: the learned identity only.
        assert!(process.learn(identity(CHILDREN[2]), &all));
        assert_eq!(process.candidates(&all), vec![identity(CHILDREN[2])]);
        // After a seal with nothing learned: the leader only.
        let sealed = PeerProcess::new(identity(LEADER));
        sealed.seal();
        assert_eq!(sealed.candidates(&all), vec![identity(LEADER)]);
    }

    #[test]
    fn the_learn_step_takes_the_leader_or_a_direct_child() {
        let all = table();
        let process = PeerProcess::new(identity(LEADER));
        assert!(process.learn(identity(LEADER), &all), "the leader passes");
        assert_eq!(process.state(), PeerState::Bound(identity(LEADER)));
        let process = PeerProcess::new(identity(LEADER));
        assert!(process.learn(identity(CHILDREN[0]), &all), "a child passes");
        assert_eq!(process.state(), PeerState::Bound(identity(CHILDREN[0])));
    }

    /// Design section 7.2, O3, and test 4 of `docs/drivers.md`, "The npm
    /// launcher of Codex and O3": only the leader and its direct children
    /// can be learned.
    #[test]
    fn the_learn_step_refuses_each_other_owner_and_sets_nothing() {
        let all = table();
        let process = PeerProcess::new(identity(LEADER));
        let not_in_the_table = identity(700);
        let wrong_start = ProcessIdentity {
            started_at_us: identity(CHILDREN[1]).started_at_us + 1,
            ..identity(CHILDREN[1])
        };
        for owner in [
            identity(UNRELATED),
            identity(GRANDCHILD),
            identity(OLDER_CHILD),
            not_in_the_table,
            wrong_start,
        ] {
            assert!(!process.learn(owner, &all), "{owner:?}");
            assert_eq!(process.state(), PeerState::Learning, "{owner:?}");
        }
        // With no leader in the snapshot, no owner passes, also the leader.
        let no_leader: Vec<ProcessFacts> = all
            .iter()
            .copied()
            .filter(|facts| facts.pid != LEADER)
            .collect();
        for owner in [identity(LEADER), identity(CHILDREN[0])] {
            assert!(!process.learn(owner, &no_leader), "{owner:?}");
            assert_eq!(process.state(), PeerState::Learning);
        }
        // The state can still learn after the refusals.
        assert!(process.learn(identity(CHILDREN[0]), &all));
    }

    #[test]
    fn the_learn_step_takes_one_identity_and_the_seal_ends_it() {
        let all = table();
        let leader = identity(LEADER);
        let (child, other) = (identity(CHILDREN[0]), identity(CHILDREN[1]));
        let process = PeerProcess::new(leader);
        assert_eq!(process.state(), PeerState::Learning);
        assert!(!process.is_sealed());
        assert!(process.learn(child, &all), "the first owner is learned");
        assert_eq!(process.state(), PeerState::Bound(child));
        assert!(
            process.learn(child, &all),
            "the learned identity passes again"
        );
        assert!(!process.learn(other, &all), "a second owner does not pass");
        assert!(
            !process.learn(leader, &all),
            "after the learn, the leader does not pass"
        );
        process.seal();
        assert!(process.is_sealed());
        assert_eq!(process.state(), PeerState::Bound(child));
        assert!(process.learn(child, &all));
        assert!(!process.learn(other, &all));
    }

    #[test]
    fn a_learn_after_the_seal_sets_nothing() {
        let all = table();
        let leader = identity(LEADER);
        let child = identity(CHILDREN[0]);
        let process = PeerProcess::new(leader);
        process.seal();
        process.seal();
        assert_eq!(process.state(), PeerState::Bound(leader));
        assert!(!process.learn(child, &all), "a child after the seal");
        assert_eq!(process.state(), PeerState::Bound(leader));
        assert!(
            process.learn(leader, &all),
            "the leader passes after the seal"
        );
        // The learn of the leader set nothing: a child still does not pass.
        assert!(!process.learn(child, &all));
        assert_eq!(process.state(), PeerState::Bound(leader));
    }

    /// Learns of 8 different owners at the same time from 8 threads: exactly
    /// one passes, and a learn after the seal sets nothing. This is a smoke
    /// test of "one state behind one lock", not a proof: the proof is that
    /// `LearnState::learn` reads and writes under the one guard of `learn`.
    #[test]
    fn learns_at_the_same_time_give_exactly_one_pass() {
        let all = Arc::new(table());
        for round in 0..3_000_u32 {
            let process = PeerProcess::new(identity(LEADER));
            let barrier = Arc::new(std::sync::Barrier::new(CHILDREN.len()));
            let threads: Vec<_> = CHILDREN
                .iter()
                .map(|pid| {
                    let owner = identity(*pid);
                    let (process, barrier, all) =
                        (Arc::clone(&process), Arc::clone(&barrier), Arc::clone(&all));
                    std::thread::spawn(move || {
                        barrier.wait();
                        (owner, process.learn(owner, &all))
                    })
                })
                .collect();
            let results: Vec<(ProcessIdentity, bool)> =
                threads.into_iter().map(|t| t.join().unwrap()).collect();
            let passed: Vec<ProcessIdentity> = results
                .iter()
                .filter(|(_, passed)| *passed)
                .map(|(owner, _)| *owner)
                .collect();
            assert_eq!(passed.len(), 1, "round {round}: {results:?}");
            assert_eq!(process.state(), PeerState::Bound(passed[0]));
            process.seal();
            assert!(!process.learn(identity(LEADER), &all));
            assert_eq!(process.state(), PeerState::Bound(passed[0]));
        }
        // The same race with the seal: a learn that loses to the seal sets
        // nothing, and one that wins is the bound process.
        for round in 0..500_u32 {
            let process = PeerProcess::new(identity(LEADER));
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let child = identity(CHILDREN[0]);
            let learner = {
                let (process, barrier, all) =
                    (Arc::clone(&process), Arc::clone(&barrier), Arc::clone(&all));
                std::thread::spawn(move || {
                    barrier.wait();
                    process.learn(child, &all)
                })
            };
            barrier.wait();
            process.seal();
            let passed = learner.join().unwrap();
            let expected = if passed { child } else { identity(LEADER) };
            assert_eq!(process.state(), PeerState::Bound(expected), "round {round}");
        }
    }

    /// The deadline of `wait_bound` (issue #563): one tokio instant.
    fn after(limit: Duration) -> tokio::time::Instant {
        tokio::time::Instant::now() + limit
    }

    #[tokio::test(start_paused = true)]
    async fn wait_bound_returns_at_the_bind() {
        let slot = Arc::new(BusPeer::default());
        let waiter = tokio::spawn({
            let slot = Arc::clone(&slot);
            async move {
                let start = tokio::time::Instant::now();
                let bound = slot.wait_bound(after(Duration::from_secs(2))).await;
                (bound, start.elapsed())
            }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let process = live();
        slot.bind(Arc::clone(&process)).unwrap();
        let (bound, waited) = waiter.await.unwrap();
        assert!(Arc::ptr_eq(&bound.unwrap(), &process));
        assert_eq!(waited, Duration::from_millis(500));
        // A slot that is bound already returns at once, also after its
        // deadline.
        let start = tokio::time::Instant::now();
        assert!(slot.wait_bound(start).await.is_some());
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn wait_bound_gives_none_at_the_deadline() {
        let slot = BusPeer::default();
        let start = tokio::time::Instant::now();
        assert!(
            slot.wait_bound(after(Duration::from_secs(2)))
                .await
                .is_none()
        );
        assert_eq!(start.elapsed(), Duration::from_secs(2));
        // A mark is no bind.
        slot.mark_refused();
        assert!(
            slot.wait_bound(after(Duration::from_millis(10)))
                .await
                .is_none()
        );
        // A deadline in the past gives `None` at once.
        let start = tokio::time::Instant::now();
        assert!(slot.wait_bound(start).await.is_none());
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    /// Compiles only when the two traits are object safe and the futures are
    /// `Send`.
    fn assert_send<T: Send>(_: &T) {}

    #[test]
    fn the_traits_are_object_safe_and_send() {
        fn takes(_: Option<Box<dyn AgentDriver>>, _: Option<Arc<dyn DriverFactory>>) {}
        takes(None, None);
        let factory: Option<Arc<dyn DriverFactory>> = None;
        assert_send(&factory);
    }
}
