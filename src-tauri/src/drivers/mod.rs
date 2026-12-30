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
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::cli_env::AgentEnv;
use crate::model::{
    CapabilityView, Effort, InputId, LaunchEnv, MemberId, PermissionId, PermissionPreset,
    ProjectFile, ProviderId, Route, SessionId, TurnId, UnixMillis,
};
pub use crate::model::{CompactionCause, CredentialState, RepoTrust, StopReason};
use crate::process::{ProcessError, ProcessSpawner};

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

/// A URL that holds a member token. `Debug` and `Display` print `<bus url>`.
/// It never goes in the arguments of a process or in a log (PRD 9, PRD 12).
#[derive(Clone, PartialEq, Eq)]
pub struct BusUrl(String);

impl BusUrl {
    /// Wraps a URL. Only the bus makes one.
    pub fn new(url: String) -> Self {
        Self(url)
    }

    /// The URL itself. Use it only to give it to the CLI.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://127.0.0.1:4100/mcp/0123456789abcdef";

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
