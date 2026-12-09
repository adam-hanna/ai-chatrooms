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

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::cli_env::AgentEnv;
pub use crate::model::{CredentialState, StopReason};
use crate::model::{
    Effort, InputId, LaunchEnv, MemberId, PermissionId, PermissionPreset, ProviderId, Route,
    SessionId, TurnId, UnixMillis,
};
use crate::process::{ProcessError, ProcessSpawner};

pub mod claude;
pub mod codex;
pub mod fake;

/// The capacity of the event channel of one driver.
pub const EVENT_CHANNEL_CAPACITY: usize = 256;

/// The result of a driver call.
pub type DriverResult<T> = Result<T, DriverError>;

/// The driver of one member. Only the member actor of the supervisor calls it.
#[async_trait]
pub trait AgentDriver: Send {
    fn capabilities(&self) -> Capabilities;
    async fn list_models(&mut self) -> DriverResult<Vec<ModelInfo>>;
    async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId>;
    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()>;
    async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>>;
    async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId>;
    async fn steer(&mut self, input: TurnInput) -> DriverResult<()>;
    async fn interrupt(&mut self) -> DriverResult<()>;
    async fn compact(&mut self, keep: Option<String>) -> DriverResult<()>;
    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()>;
    async fn set_model(&mut self, model: &str, effort: Effort) -> DriverResult<()>;
    async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()>;
    async fn shutdown(&mut self) -> DriverResult<()>;
}

/// One for each provider. Lives as long as the core.
#[async_trait]
pub trait DriverFactory: Send + Sync {
    fn descriptor(&self) -> &ProviderDescriptor;
    /// The no-turn check of PRD 5 (d). `env` has no route variable.
    async fn credential_state(&self, executable: &Path, env: &AgentEnv) -> CredentialState;
    /// Makes the driver of one member. It starts no session.
    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>>;
}

/// The static facts about one provider. `cli_env` reads them: it knows no
/// provider by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDescriptor {
    pub id: ProviderId,
    pub display_name: &'static str,
    pub executable_name: &'static str,
    pub version_args: &'static [&'static str],
    pub help_args: &'static [&'static str],
    /// Each flag that the driver passes.
    pub required_flags: &'static [&'static str],
    /// Flags that work, but are not in `--help` (PRD 13).
    pub undeclared_flags: &'static [&'static str],
    /// `docs/drivers.md`, "Variables to remove".
    pub route_variables: &'static [&'static str],
    pub login_command: &'static str,
}

/// What the factory gives the driver of one member.
pub struct DriverContext {
    pub member: MemberId,
    /// The full path of the CLI, from `cli_env`.
    pub executable: PathBuf,
    /// The environment of agent processes (`docs/design.md`, section 6).
    pub env: Arc<AgentEnv>,
    /// Starts each child process (`docs/design.md`, section 4.5).
    pub spawner: Arc<dyn ProcessSpawner>,
    /// Owned by the app, one for each member, in the scratch root of the
    /// core (mode 0700, `docs/design.md`, section 4.4).
    pub scratch_dir: PathBuf,
    /// The sender of the event channel. The supervisor holds the receiver.
    pub events: mpsc::Sender<DriverEvent>,
}

impl fmt::Debug for DriverContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DriverContext")
            .field("member", &self.member)
            .field("executable", &self.executable)
            .field("env", &self.env)
            .field("scratch_dir", &self.scratch_dir)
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

/// One session of `list_sessions` (M2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: SessionId,
    pub first_prompt: String,
    pub cwd: PathBuf,
    pub last_active: UnixMillis,
}

/// The answer to a permission request (M3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny { reason: Option<String> },
}

/// Why a compaction occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionCause {
    /// The driver requested it.
    Requested,
    /// The CLI started it.
    Provider,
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
}

/// An event of a driver, in the order in which the CLI produced it.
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
    /// M3.
    PermissionRequest {
        id: PermissionId,
        tool: String,
        input: serde_json::Value,
    },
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
