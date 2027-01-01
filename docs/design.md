# Engineering design for M1

This document fixes the contracts that the M1 code is built on. It covers only what the PRD leaves open. Read the PRD first (`docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`), then "Summary for the drivers" in `docs/drivers.md`.

Many agents build M1 in parallel, each from one issue. Thus the code blocks below are the contract. The issue "Core contracts" (wave 0) puts them in the repository, and it creates each source file of the module map as a stub, so that the module tree and `Cargo.toml` are complete. After that, an issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns.

The M1 issues are #56 to #76. Issue #27 has the wave plan with the files that each issue owns.

M2 adds to this contract in `docs/design-m2.md`. That document lists each M2 change to a contract of this document in its section 13. Each other rule here stays valid for M2.

M3 adds to this contract in `docs/design-m3.md`. Its section 15 lists each M3 change to a contract of this document or of `docs/design-m2.md`.

Rules for a reader who builds from this document:

- Where this document and the PRD differ, section 10 lists the difference, and the PRD is corrected in the same PR.
- A code block gives names, fields and signatures. Derives, doc comments and private helpers are the work of the issue.
- Items with the mark "M3" or "M2" exist in the types. M1 code does not implement them.

## 1. Module map and ownership

```
src-tauri/
  migrations/           SQL migrations. Never edit one after it is merged into develop.
  templates/            protocol_card.txt, first_turn.txt
  src/
    model/              IDs, rows, enums, UI payload types. No logic. Imports nothing from the crate.
    store/              The only module that holds SQL.
    hub/                Rooms, members, message log, routing, deliveries. One actor.
    supervisor/         One actor for each agent member. State machine, turn queue.
    drivers/            The driver trait, FakeDriver, claude/, codex/.
    bus_mcp/            Bus MCP server: tokens, tools, HTTP transport.
    cli_env/            Login-shell probe, agent environment, CLI discovery, flag check, provider status.
    process/            Start and stop of child processes. All platform-specific process code.
    commands.rs         Tauri commands. Thin: one call to a handle or to a store read.
                        One file for each area in commands/, for example commands/app.rs.
    events.rs           UiEvent, EventSink, and the Tauri implementation of the sink.
    state.rs            Core: the composition root. Startup, recovery, shutdown.
    error.rs            Error and CommandError (from the scaffold).
    data_dir.rs         The data directory rule: override, .dev-data/ of the tree, app data (scaffold).
    instance.rs         The single-instance guard: the lock of the data directory, the focus request (#78).
    logging.rs          The tracing subscriber (scaffold).
    command_list.rs     The one list of Tauri commands. build.rs and commands.rs read it (scaffold).
  tests/                Integration tests, the property test, live tests, fixtures.
src/
  bindings/             Generated TypeScript types. Never edit by hand.
  core/                 Typed wrappers for commands and events.
  state/                The reducer and the store hook. Pure functions.
  features/             setup/, timeline/, composer/, members/. React components.
```

| Module | Owns | May import | Must not know |
| --- | --- | --- | --- |
| `model` | Shared types | Nothing from the crate | Anything about SQL, Tauri or a provider |
| `store` | The connection pools, each SQL statement, row mapping | `model`, `process::ProcessIdentity` | Routing rules, drivers |
| `hub` | All writes to `rooms`, `members`, `messages`, `deliveries` | `model`, `store`, `events::EventSink` | Provider names, drivers, the supervisor types (it sees only the trait `SupervisorLink`) |
| `supervisor` | The driver of each member, member state, turns. Writes `sessions`, `turns`, `turn_events` | `model`, `store`, `hub::HubHandle`, `drivers` (the traits only), `cli_env::ProviderService`, `bus_mcp::BusEndpoints`, `events::EventSink` | Provider names, CLI flags, protocol messages |
| `drivers` | Each vendor protocol, each child process of a CLI | `model`, `process`, `cli_env` (types only) | The hub, the store, the UI |
| `bus_mcp` | Tokens, the tool schemas, the HTTP server | `model`, `store` (reads only), `hub::HubHandle` | Drivers, provider names |
| `cli_env` | The environment of each agent process, the path of each CLI, the provider status | `model`, `process`, `drivers::DriverFactory` (the trait only) | Provider names. They come from `ProviderDescriptor`. |
| `process` | Spawn, stop, the record of each child, the startup sweep. Writes `child_processes` | `model`, `store` | What the child is |
| `commands`, `events` | The UI boundary | Handles of all modules | Nothing durable. No logic. |
| `src/` (UI) | Rendering and user input | `src/bindings`, `src/core` | Any state that the core does not send |

Hard rules:

- The strings `claude` and `codex` do not occur in `hub/`, `supervisor/`, `bus_mcp/`, `store/` or `model/`. A provider is a `ProviderId` value that comes from the database or from a `ProviderDescriptor`. The test `tests/architecture.rs` reads the source files and fails on a hit.
- Platform-specific code is permitted only in `process/platform.rs`: `unsafe` (with `#[allow(unsafe_code)]` on each function), `target_os`, `target_family`, `target_vendor`, a `#[cfg]`, `#![cfg]`, `#[cfg_attr]` or `cfg!` with `unix` or `windows` anywhere up to its closing bracket (also over more than one line; a call of a function named `cfg` is not one), the paths `os::unix`, `os::windows`, `os::fd`, `os::macos`, `os::linux`, `os::darwin` (also in a `{..}` list), `signal::unix`, and `net::Unix..`. The crate lint changes from `forbid` to `deny`. `tests/architecture.rs` reads the code with no comment and no string, and fails on a hit.
- The test seams of `cli_env` occur in `src/` only in `cli_env/` and in test code: each use of the names `for_fake_providers` and `check_cli`. Test code is a file `tests.rs`, a file in a directory `tests`, a file with `#![cfg(test)]`, the file of a `#[cfg(test)] mod name;`, or an item (a module, a function, a `use`) with `#[cfg(test)]` or `#[cfg(all(test, ..))]`, up to the end of its block. A module file is test code only when each `mod` that names it is test code. The check refuses a `path` attribute, because it does not follow one. `tests/architecture.rs` checks it, so the app always runs the CLI checks with `ProviderOptions::default()`.
- No `sqlx::query!` macro. Use `sqlx::query` and `sqlx::query_as` with hand-written row mapping. The build needs no database.

## 2. Shared types

### 2.1 IDs and enums (`model/`)

Each ID is a newtype of `String`. serde writes a newtype struct as its inner value, so an ID is a plain string in JSON and a `string` alias in TypeScript. (ts-rs does not read `#[serde(transparent)]`, so the types do not use it.) Each ID has `new_v7()`, `as_str()`, `Display` and `From<String>`. The core makes `RoomId`, `MemberId`, `SessionRowId` and `InputId` as UUID v7 text. A driver makes or reports `SessionId` (the vendor session), `TurnId` and `PermissionId`. A `TurnId` is unique in the database: each driver returns a UUID.

```rust
pub struct RoomId(pub String);      pub struct MemberId(pub String);
pub struct SessionRowId(pub String); pub struct SessionId(pub String);
pub struct TurnId(pub String);      pub struct InputId(pub String);
pub struct PermissionId(pub String); pub struct ProviderId(pub String);
pub type Seq = i64;                  // 1, 2, 3, ... in one room
pub type UnixMillis = i64;

pub enum RoomState     { Running, Paused, Closed }
pub enum MemberKind    { Agent, Human, External }
pub enum MemberState   { Starting, Idle, Running, NeedsApproval, Compacting, Held, Error, Stopped }
pub enum MessageKind   { Message, Task, Result, Question, Fyi, System }
pub enum RoutingState  { Addressed, NeedsRouting, Routed, Dismissed, StoredOnly }
pub enum DeliveryState { Pending, InTurn, Done, Failed }
pub enum Effort        { Low, Medium, High, Max }
pub enum PermissionPreset { Ask, EditWorktree, FullAuto }
pub enum LaunchEnv     { Native }
pub enum Route         { Subscription, ApiKey }
pub enum SessionOrigin { Started, Adopted, Restarted }
pub enum MemberErrorKind { LoginNeeded, ProviderNotFound, StartCheckFailed, ProcessExited, Other }
// The UI shows these two, so they live in `model`. `drivers` re-exports them.
pub enum StopReason    { Completed, Interrupted, Failed }
pub enum CredentialState { Subscription, LoginNeeded, ApiKey, NoCredential, Unknown }
// The text columns of PRD 10 that the store reads and writes.
pub enum TurnTrigger   { Start, Delivery, Compact, Handoff, Human, Cli }   // turns.trigger
pub enum TurnState     { Running, Completed, Interrupted, Failed }   // turns.state
pub enum TurnEventKind { Text, ToolCall, ToolResult, Error }         // turn_events.type
pub enum EndReason     { Exited, Stopped, Swept }                    // child_processes.end_reason
```

Each enum has `#[serde(rename_all = "snake_case")]`, `fn as_str(&self) -> &'static str`, `ALL` (each value) and `FromStr` (error `ParseEnumError`). The store writes `as_str()`. The same text goes to the UI.

```rust
pub struct Room {
    pub id: RoomId, pub name: String, pub brief: String,
    pub repo_path: Option<String>, pub state: RoomState,
    pub next_seq: Seq, pub created_at: UnixMillis,
}

pub struct Member {
    pub id: MemberId, pub room_id: RoomId, pub name: String,
    pub kind: MemberKind, pub role: String, pub is_moderator: bool,
    pub provider: Option<ProviderId>, pub model: Option<String>, pub effort: Option<Effort>,
    pub prompt: String, pub permission_preset: Option<PermissionPreset>,
    pub launch_env: LaunchEnv, pub cwd: Option<String>,
    pub status: MemberStatus, pub joined_seq: Seq, pub removed_at: Option<UnixMillis>,
}

/// The state of a member with the facts that the UI shows beside it.
pub struct MemberStatus {
    pub state: MemberState,
    pub error: Option<MemberError>,   // set only when state is Error
    pub route: Option<Route>,         // from SessionReady
}
pub struct MemberError { pub kind: MemberErrorKind, pub message: String }

pub struct Message {
    pub room_id: RoomId, pub seq: Seq, pub from: MemberId,
    pub to: Vec<MemberId>,            // after the expansion of "all"
    pub kind: MessageKind, pub body: String, pub reply_to: Option<Seq>,
    pub depth: u32, pub urgent: bool, pub routing_state: RoutingState,
    pub sent_in_turn: Option<TurnId>, pub created_at: UnixMillis,
}

pub struct Delivery {
    pub room_id: RoomId, pub seq: Seq, pub recipient: MemberId,
    pub state: DeliveryState, pub attempts: u32,
    pub input_id: Option<InputId>,    // the turn input that carries it
    pub turn_id: Option<TurnId>,      // set when the turn completes
}
```

Limits (constants in `model`): `MAX_BODY_BYTES = 32 * 1024`, `MAX_DELIVERY_ATTEMPTS = 3`, `MAX_NAME_LEN = 24`. A member name matches `[a-z0-9-]{1,24}`. The names `all` (`ALL_MEMBERS`) and `human` (`HUMAN_MEMBER_NAME`) are reserved. `MemberStatus::new(state)` gives a status with no error and no route.

### 2.2 The driver contract (`drivers/mod.rs`)

The trait is the corrected sketch of PRD 6.1 with three changes (section 10, items 1 to 3). It uses the `async-trait` crate, so `Box<dyn AgentDriver>` is object safe and each future is `Send`.

```rust
pub type DriverResult<T> = Result<T, DriverError>;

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
    /// Issue #361: the check starts its CLI through `spawner`, as a
    /// recorded child (`cli_env::service::run_check`).
    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState;
    /// Makes the driver of one member. It starts no session.
    async fn create(&self, ctx: DriverContext) -> DriverResult<Box<dyn AgentDriver>>;
}

pub struct ProviderDescriptor {
    pub id: ProviderId,
    pub display_name: &'static str,
    pub executable_name: &'static str,
    pub version_args: &'static [&'static str],
    pub help_args: &'static [&'static str],
    pub required_flags: &'static [&'static str],   // each flag that the driver passes
    pub undeclared_flags: &'static [&'static str], // work, but are not in --help (PRD 13)
    pub route_variables: &'static [&'static str],  // docs/drivers.md, "Variables to remove"
    pub login_command: &'static str,
}

pub struct DriverContext {
    pub member: MemberId,
    pub executable: PathBuf,              // full path, from cli_env
    pub env: Arc<AgentEnv>,               // section 6
    pub spawner: Arc<dyn ProcessSpawner>, // section 4.5
    pub scratch_dir: PathBuf,             // owned by the app, one for each member, in the scratch root (mode 0700)
    pub events: mpsc::Sender<DriverEvent>,
}

pub struct LaunchConfig {
    pub launch_env: LaunchEnv,
    pub cwd: PathBuf,
    pub model: Option<String>,            // None: the default of the CLI
    pub effort: Option<Effort>,           // None: the default of the CLI
    pub instructions: String,             // protocol card, brief, agent prompt
    pub bus_url: BusUrl,                  // holds the member token
    pub permission_preset: PermissionPreset,
}

pub struct TurnInput { pub id: InputId, pub text: String }

pub struct Capabilities {
    pub resume: bool, pub list_sessions: bool, pub steer: bool,
    pub compact: bool, pub compact_keep: bool, pub set_model_live: bool,
    pub effort_levels: Vec<Effort>,
    pub reports_context_usage: bool, pub permission_requests: bool,
}
pub struct ModelInfo { pub id: String, pub display_name: String, pub is_default: bool, pub effort_levels: Vec<Effort> }
pub struct SessionSummary { pub id: SessionId, pub first_prompt: String, pub cwd: PathBuf, pub last_active: UnixMillis }

pub enum Decision { Allow, Deny { reason: Option<String> } }
pub use crate::model::{StopReason, CredentialState};   // section 2.1
pub enum CompactionCause { Requested, Provider }
pub enum ErrorKind { LoginNeeded, OutputLost, Other }   // OutputLost: issue #170, see the rule below

pub enum DriverEvent {
    SessionReady { session_id: SessionId, route: Route },
    TurnStarted { turn_id: TurnId },
    TextDelta { text: String },
    ThinkingDelta { text: String, new_part: bool },        // #490: design-agent-view.md, 4.6
    ToolCall { id: String, name: String, input: serde_json::Value },
    ToolResult { id: String, ok: bool, summary: String },
    PermissionRequest { id: PermissionId, tool: String, input: serde_json::Value },
    PermissionClosed { id: PermissionId },
    Usage { context_tokens: u64, context_window: Option<u64>, input: u64, output: u64 },
    TurnCompleted { turn_id: TurnId, stop: StopReason, inputs: Vec<InputId> },
    Compacted { cause: CompactionCause, before_tokens: Option<u64> },
    Error { message: String, kind: ErrorKind, recoverable: bool },
    Exited { code: Option<i32> },
    InputsCancelled { inputs: Vec<InputId> },              // M4: design-m4.md, 7.3
    StoppedByApp,                                          // M5: design-m5.md, 18
    Plan { explanation: Option<String>, steps: Vec<PlanStep> }, // #466: design-agent-view.md, 12
    SubagentText { parent: String, text: String },         // #466: design-agent-view.md, 12
}

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("the driver does not support {0}")]          Unsupported(&'static str),
    #[error("login needed: {0}")]                          LoginNeeded(String),
    #[error("start check failed: {check}: {message}")]     StartCheck { check: StartCheck, message: String },
    #[error("configuration not valid: {0}")]               InvalidConfig(String),
    #[error("no session")]                                 NoSession,
    #[error("unknown session {0}")]                        UnknownSession(String),
    #[error("a turn runs")]                                TurnRunning,
    #[error("protocol error: {0}")]                        Protocol(String),
    #[error("the CLI did not answer in {0:?}")]            Timeout(Duration),
    #[error("the process exited (code {code:?})")]         Exited { code: Option<i32> },
    #[error("process error: {0}")]                         Process(#[from] ProcessError),
}
pub enum StartCheck { Route, BusConnection, McpIsolation }

/// A URL that holds a member token. `Debug` and `Display` print `<bus url>`.
pub struct BusUrl(String);
impl BusUrl { pub fn new(url: String) -> Self; pub fn expose(&self) -> &str; }
pub const EVENT_CHANNEL_CAPACITY: usize = 256;
```

Rules of the contract. PRD 6.1 has the rules for each provider. These rules are for both sides:

- **Events flow on one bounded channel** (`mpsc::channel(256)`). The supervisor makes the channel and gives the sender to `DriverFactory::create`. The trait has no `events()` method. The driver sends events in the order in which the CLI produced them.
- **Backpressure.** The reader task of a driver awaits `send`. When the supervisor is slow, the reader stops, and the pipe of the CLI fills. No event is dropped.
- **The supervisor drains events while a driver call is pending.** It runs each call in a `select!` with `recv()` of the channel. A driver method can thus send events before it returns. **When a call ends, each event that is in the channel at that moment goes to the machine before the result of the call** (issue #195). So an event that a driver sent before its call returned always comes first.
- **Each started turn ends one time.** After `TurnStarted`, the driver sends one `TurnCompleted` for that turn, or `Exited`. `Exited` is the last event of a driver. After it the supervisor drops the driver and makes a new one.
- **A turn that the CLI starts by itself (issue #195).** A CLI can start a turn with no input of the supervisor: Claude Code 2.1.335 does it when a background task of the agent ends (section 5.4), and Codex can start a turn alone (the rules of the Codex driver below, issue #200). The driver reports such a turn like each other turn: `TurnStarted`, its events (text, tool calls, usage, errors), and one `TurnCompleted` with `inputs: []`, or `Exited`. The supervisor knows the turns of its own prompts, so a `TurnStarted` with no prompt that waits for it is such a turn. While it runs, `prompt` returns `TurnRunning` (the rule below), and the supervisor keeps the member busy until its end (section 4.2). A bus call in it is a call of the member, as each bus call is (section 5.1): the token gives `from`, and the depth is that of a turn with no input message (PRD 7.1).
- **`start` and `resume` return after the three checks** of PRD 6.1 (route, bus connection, MCP isolation). They send `SessionReady` before they return. A failed check is `DriverError::StartCheck`. A logged-out CLI is `DriverError::LoginNeeded`.
- **`prompt` returns when the CLI has the input.** It returns `TurnRunning` if a turn runs. The supervisor never causes this error. It is a guard. A driver returns `TurnRunning` only when no CLI got the input and no `TurnStarted` went out for it: it sees a turn that the supervisor did not start, for example a late turn of an earlier driver on the same Codex thread. **A driver that sees only such a late turn waits for it to end first, for at most a short limit (a few seconds, less than `Limits::prompt`), and only then returns `TurnRunning`.** The supervisor adds no delay of its own: a restart takes only the time of `DropDriver` and `Resume`. The wait of the driver makes the restarts cover the life of a late turn, also when the late state outlives the dropped driver (for example a guard of a thread in a shared process). The supervisor returns the inputs with no attempt counted, drops the driver and restarts it, as at an exit before the turn began (section 4.2, issue #161). The supervisor itself never returns `TurnRunning`: the actor refuses a second call with `Protocol`, so that a fault of the supervisor gives `error`. **A turn that the CLI started by itself is not such a late turn** (issue #195): the driver sent its `TurnStarted`, so the driver and the supervisor agree on it. A driver that refuses a prompt because of such a turn returns `TurnRunning` at once, **after** the `TurnStarted` of that turn is in the channel (the Claude driver flushes its outbox first). The supervisor then sees a `TurnStarted` during the call: it returns the inputs with no attempt counted, keeps the driver, and waits for the end of that turn (section 4.2). The Codex driver waits until the forwarder passed that `TurnStarted` to the channel (issue #200, below).
- **`TurnStarted` before the agent can work on the input** (issues #150, #201). The supervisor counts an attempt at an exit only when the turn began (section 4.2, "Automatic restarts"). So a driver sends `TurnStarted` for a prompt before the agent can act on its input, and at the latest before the `Exited` that follows it on the channel. The Codex driver sends it before the CLI can have the input. The Claude driver sends it at the `command_lifecycle` `started` line of the input: the CLI holds a written input (`queued`) and does no work on it before that line (section 5.4, issue #201). `prompt` returns `DriverError::Exited` only when no CLI got the input. A driver that cannot keep the first rule sends its own `TurnStarted` and `TurnCompleted { Failed }` for a turn that may have run, before `Exited`. Else an agent could run tools on the input, exit, and get the same input again with no attempt counted.
- **Each turn of a prompt lists its input** (issue #201). The `TurnCompleted` of the turn of a prompt lists the input of the prompt, also at a failure or an exit. A turn that the CLI started by itself lists an input only when the CLI took that input into it (the Claude CLI takes a written input into a running turn at a tool boundary). The supervisor finishes an input as done only at a `TurnCompleted` that lists it (section 4.2).
- **`shutdown` is graceful and has a limit.** It calls `ChildControl::stop`, which is the stop procedure of section 4.5. It is safe to call two times.
- **A dropped call.** The supervisor can drop the future of a call (a time limit, a shutdown). After that, the only valid call is `shutdown`, and `shutdown` must then stop each process that the driver started, also one that the dropped call started.
- **A dropped driver.** A drop of the driver (its member actor stopped, also by `Core::abort`) closes it at once, and its `Drop` aborts each task that it started. **The invariant: when `drop` or `shutdown` returns, no task of the driver sends an event or starts an I/O action after that point (a request to the CLI, a tool call), and each task of the driver ends with no help of the receiver of the events.** To keep it on a multi-thread runtime, each "check the state, then act" must be one step for `Drop`. For an event: wait for room first with no lock held (`events.reserve().await`), then take the state lock, check, `permit.send(event)` (it does not wait), and release the lock. For the start of an I/O action: take a start lock, check the state, and make the first poll of the action (its start) before the lock is released. `Drop` and `shutdown` take the same locks to close the driver. A check, a release of the lock and then the act has a window: a test saw an event after the drop in about 2 % of the runs, and a started call in about 1 of 2000. Each task must end with no help of the receiver: `Drop` aborts each task of the driver, also one that started while the drop ran (abort it at once when the driver is already closed), and each await of a task is a point where the abort stops it. An action that started before the close is not undone: it stops at the next await of its task, which the abort cancels, and its result gives no event. The invariant covers the tasks of the driver only. With a real CLI the child process makes the tool calls, not a task of the driver, so the bus can get a call until the process is dead. An action that started before the close can also have an effect after the close: a bus call that put a command in the channel of the hub before the abort leaves the command there, and the hub commits it later. `FakeControl::live_tasks() == 0` does not count the hub, so the hub can commit after it. A test that reads the hub after the drop of a driver uses one of these exact methods:

- Put a `Wait` step after the last `Send`. Read the events up to the `ToolResult` of that `Send` (the hub answers after its commit), and close the driver while the turn waits at the gate.
- Wait for `live_tasks() == 0`, then make one round trip through the hub (any command with a reply) before the read. The channel of the hub is in order, so each earlier command is then handled. This method holds only for a `FakeBus` that gives its command to the hub in the task of the driver (in the same process, with no server between). An `HttpFakeBus` (`tests/common/mod.rs`) calls the bus MCP server over HTTP. The server handles the call in a task of its own, which the abort of the driver task does not stop, so its command can reach the hub after the round trip. With an `HttpFakeBus`, use the first method or `Core::abort`.
- Use `Core::abort` with tokens: it waits for the hub task and the turn tasks. A driver that keeps a `CoreToken` of the core (section 4.4) gives each of its tasks a clone, so that `Core::abort` also waits for them.
- **Calls after `Exited`.** Each call on a driver that exited returns `DriverError::Exited`. A driver can also return it from `prompt` for a process that is going away (it asked the process to stop, or the process exited and the driver has not yet sent `Exited`), but only when no CLI got the input and no `TurnStarted` went out for it (the Claude driver, section 5.4, #153). A call before the supervisor can know of the exit is correct. A call after the supervisor read `Exited`, or after a call returned that error, breaks the rule "drop the driver".
- **A lost output (issue #170).** A driver that cannot read the output of the running turn, and cannot know how the turn ended, sends `Error { kind: OutputLost, recoverable: false }` and stops its process. The turn then ends `TurnCompleted { Failed }`, and `Exited` follows. The supervisor resumes the same session, and the messages of the turn come again with a note (section 4.2, "The turn input"). The Claude driver is the only driver that sends it in M1 (section 5.4, "A lost line").
- **Debug output.** `TurnInput`, `DriverEvent` and `HubCommand` hold message bodies and tool inputs in their `Debug` output. Log such a value only at debug level.
- **A model that is not in `list_models` is `InvalidConfig`** at `start` and `resume`. A driver sends only values from its list (PRD 6.3).
- **Logging.** A driver logs CLI output only at debug level, and never the outputs of "Never log" in `docs/drivers.md`. `AgentEnv` and `BusUrl` have no `Debug` output of their values.

One `codex app-server` process serves all Codex members (PRD D11). The factory owns that process. Each driver is one thread on it. When the process exits, the factory sends `Exited` to each driver. The next `create` starts a new process.

The Codex driver keeps the rules above in this way (issue #67):

- **Events and the budget of a member.** The reader of the shared process does not await the event channel of one supervisor: then a slow supervisor would stop each member of the process. The reader puts the events of each member in the queue of that member, and one forwarder task for each member awaits each `send` on the bounded channel. The queue of a member has a hard budget: 8 MiB of memory and 4096 events (`CodexOptions::queue_bytes`, `queue_events`). The memory is the real memory of each event (`server::event_memory`, `server::value_memory`): the queue entry, the capacity of each text, and for a JSON value 32 bytes for each value, 640 bytes for each object and 96 bytes and the key for each object entry, as the Claude parser counts it (PR #124). A test with a counting allocator (`tests/codex_queue_memory.rs`) checks that the count is not less than the real heap. The rule for each class of event:
  - Always in, because they are few by design: `SessionReady` (one for each open), `Exited` (one), and the `TurnStarted` and `TurnCompleted` of a turn that `prompt` started (one pair for each prompt; the supervisor prompts again only after it read the end). The same for a turn that Codex started alone and whose `TurnStarted` went in under the budget: its end always goes in.
  - Over the budget: a `TextDelta` joins the `TextDelta` at the end of the queue, up to a quarter of the byte budget for one overflow episode, else it is dropped. The newest `Usage`, the newest `Compacted`, the newest fatal `Error` (`recoverable: false`) and the first `Error { LoginNeeded }` wait in one slot each. A turn that Codex started alone is dropped together with its end. Each other event (`ToolCall`, `ToolResult`, `Plan`, `SubagentText`, `ThinkingDelta`, a recoverable `Error`) is dropped. So the thinking summary goes before the text of the agent.
  - Any event over the budget starts an overflow episode. The first overflow of a turn sends `turn/interrupt` for that turn only (also a turn that Codex started alone in an open episode, whose `TurnStarted` is dropped), and that turn then ends `TurnCompleted { Failed }`, not `Interrupted`: the agent did not finish its work, and the supervisor maps `Interrupted` to done (4.2). `Failed` gives the deliveries back with a counted attempt. The other members of the process do not change.
  - The episode ends at the next event that always goes in. Before it: one `Error { kind: Other, recoverable: true }` with the cause and the count of dropped and joined events, then the slots.
  - One event is bounded at the driver boundary, with the limits of the Claude driver: a `ToolCall.input` to 1 MiB of memory, a `TextDelta` to 1 MiB, a `ThinkingDelta` (#490) to 1 MiB, an `Error.message` and a tool ID to 8 KiB, and a `ToolResult.summary` to 256 KiB and its mark (#490; it was 8 KiB). A cut ends with the mark `…[cut: larger than the limit of the driver]`. A notification with a turn ID or an item ID over 1 KiB is skipped, so no kept ID is large. A joined text is charged the growth of its capacity.
  - A server request gets no error answer while more than 1 MiB waits for the writer (Codex does not read stdin), or when its ID is over 1 KiB.
  - While a thread opens, its events wait in the same queue, under the same budget, and the forwarder does not pass them. `SessionReady` goes in front of them.
  - The memory of one member is thus at most the budget, plus a quarter of it for joined text, plus one episode end (the marker and four slots, each at most 8 KiB), plus the few events that always go in, plus the 256 events of its channel (64 MiB when each one is a result of 256 KiB, #490). The parse of one stdout line by the codec is outside this bound: the reader limits a line to `max_line_bytes`, and the codec (#62) parses it whole.
- **No event after a drop or `shutdown`.** The forwarder reserves room in the channel first, with no lock, and then checks the `closed` flag of the member and sends in one step under its lock. A drop or `shutdown` sets the flag and aborts the forwarder, also one that waits for room in a full channel.
- **`shutdown` and a dropped driver.** The Codex driver starts no process of its own. `shutdown` and a drop end the use of the thread in the same way (rule 6 of `ThreadParser`): no event goes out after they return, and each turn of the thread gets `turn/interrupt`, also a stale turn. A started turn gets it at once. A turn with a `turn/start` result and no `turn/started` gets it at its `turn/started`, because Codex refuses an earlier interrupt (#10): the process keeps it as an orphan until then. Each stale turn of the thread is also kept as a late turn of the thread (below): a new driver that resumes the thread waits for its end and does not steer it, and no driver gets its events. A failed `turn/interrupt` of such a turn that started means that Codex ended it, and it then holds the thread no longer (issue #181). An orphan did not start, and Codex refuses its interrupt (#10): it holds the thread until its end, also after a failed `turn/interrupt` (issue #190). The interrupt is sent with no wait: its open request ends at the answer, at the request limit, or when the process ends; with no runtime (a drop outside the runtime), it still goes out. The process stops when the last driver drops its handle (close stdin, then `ChildControl::stop`). `shutdown` waits for that end when its handle was the last one; a drop does not wait. After a dropped call, each call but `shutdown` returns `DriverError::Protocol`.
- **A forced end and stale turns** (issue #166, rules 1 to 6 of `ThreadParser` in `parser.rs`). When a notification that the parser cannot read blocks the thread, the driver ends the turn by force: `Error { Other, recoverable: false }`, then the events of `fail_active_turn`. Codex can still run that turn, so the parser keeps it as a stale turn, and the driver sends `turn/interrupt` for each ID of `take_interrupts` after each notification and after each forced end. When that request fails (`no active turn to interrupt`), the parser forgets the turn; when it succeeds, the `turn/completed` of the turn ends it. A `prompt` with only stale turns in its way waits for them to end, together with the late guard below at most `late_wait`: a `turn/start` now would steer the stale turn (#10). At `late_wait`, the parser forgets the stale turns and the `turn/start` goes out; a forgotten stale turn that did not start becomes an orphan of the process and gets `turn/interrupt` at its `turn/started` (issue #181); when Codex still runs such a turn, its result names that turn, the turn gets `turn/interrupt` again (it now holds the input), and `prompt` fails with `DriverError::Protocol` ("the turn already ended"). A process exit forgets the stale turns of each thread (rule 5).
- **A `turn/start` whose call ended before its result** (a time limit of `prompt`, or a dropped call) gives a **late turn**. A late turn is never a turn of a driver, in each order of its `turn/started` and its late result, also when the driver stays, and also when the supervisor dropped the driver and a new driver resumed the same thread on the same process (the Retry path of M1, issue #154):
  - The process keeps the late turns by thread, not by driver, for the life of a late record (ten times the request limit, so a turn that Codex starts much later is still known). Their notifications reach no driver that holds the thread; their `turn/completed` ends the `TurnRunning` guard.
  - While a `turn/start` waits for its result, a `turn/started` of a turn that the driver does not know, and the notifications of that turn, wait in a buffer of the member. The buffer keeps at most 4 turns and 256 notifications or 1 MiB for all of them (the memory of each value and of its method name). It keeps the first `turn/started` and the first `turn/completed` of each turn over that bound as a small copy (the thread, the turn ID, the status, and of the error value only `codexErrorInfo` and `message`, each with its own share of 16 KiB, so that a long message cannot push out the kind of the error; a part over its share is replaced by the cut mark with no text; at most 32 KiB), and nothing of a turn after its end. It counts each other notification that it drops. When the result names a buffered turn, it is the turn of `prompt`, and its notifications go to the parser in their order. When the buffer dropped some of them, an overflow episode of the queue starts at that point (also when the drops are at the end of the buffer): the same counted marker, with the cause "Codex sent too many notifications before the turn/start result", the same `turn/interrupt`, and the same outcome (`Failed` for an interrupted turn). A buffered turn that the result does not name is the late turn when a late record of the thread is open, else a turn that Codex started alone.
  - When the call ends before its result, each buffered turn is a late turn: it gets `turn/interrupt` at once (when it did not end), and its notifications are dropped.
  - A `turn/started` after the call ended, of a turn that the driver does not know, on a thread with an open late record: it is the late turn. It gets `turn/interrupt` at once, also when no driver holds the thread.
  - The late result: when its turn started already and is known as late, it got its interrupt. When its turn waits in the buffer of the driver that holds the thread now, the turn leaves the buffer and gets `turn/interrupt` at once. Else its turn gets `turn/interrupt` at once (Codex refuses it before `turn/started`, #10) and again at its `turn/started`. One exception: when a later `turn/start` of the driver that holds the thread steered the turn (#10) and its result named the turn first, the turn is the turn of that `prompt`. It does not get an interrupt, and it ends for the supervisor as Codex ends it. When the parser took the turn as a turn that Codex started alone (another turn took the late record), it gets its interrupt, and its end reaches the parser. When the turn is a stale turn of the parser, it stays with the parser, so that its end reaches the parser: it gets `turn/interrupt` again when it started, else at its `turn/started` (issue #181).
  - A `turn/start` result that names a late turn (the input steered it, #10) is an error of the call (`DriverError::Protocol`). The parser does not wait for that turn, and the late handling never interrupts a turn of `prompt`.
  - The **late guard** of a thread holds while the thread has a late `turn/start` with no result, or a late turn that did not end, each at most the request limit after the call ended or after the turn became late. A late `turn/start` whose turn is known and ended holds no guard, also before its result. The guard is on the thread: a new driver of the thread gets it too, so its input does not steer the late turn. `prompt` with only the late guard (and stale turns) in its way waits for the guard to end, at most `late_wait` (8 s): the late result, the end of a late turn, the end of the guard by time, the end or the failed interrupt of a stale turn, and the exit of the process wake it. Then it sends `turn/start`, or it returns `TurnRunning` at that limit with no request when the late guard still holds. A turn of the driver itself (a `turn/start` that waits, a buffered turn, a turn of the parser) gives `TurnRunning` at once. The Retry path thus works: a new driver that prompts at once after its resume waits for the interrupted late turn to end.
  - At the limit of a request, the driver closes the request under the state lock. When the reader closed it first, the reader has the result and sends it after it unlocks: the call waits for it. A result at the limit is thus used, and is not lost.
  - When the process exits while a turn of a live `prompt` waits in the buffer (it started, and its result did not come), Codex had the input: that turn gets `TurnStarted` and `TurnCompleted { Failed }` before `Exited`, so the exit counts an attempt (review of PR #151).
- **Limits.** Each limit of the driver is shorter than the limit of the supervisor around it (PR #132). `START_LIMIT` (60 s) covers the readiness check of the provider, `create` and `start` together: `ProviderService::ready` runs `codex login status` in at most 10 s (`CHECK_LIMIT` of `cli_env`), `create` waits for the handshake at most `handshake_timeout + 1 s` (9 s), and a whole `start` or `resume` ends in `start_timeout` (35 s), so the three end in 54 s. A unit test checks that the defaults fit in `START_LIMIT` and `PROMPT_LIMIT` with a margin. Inside the 35 s: `thread/start` and `thread/resume` in `thread_timeout` (30 s), each other request in `request_timeout` (20 s), and the unload before a resume (#205) in `request_timeout`. Together they can need more than 35 s; `start_timeout` then ends the whole call. `prompt` is the wait for the late guard and one request: `late_wait + request_timeout` (8 s + 20 s = 28 s; the supervisor waits 30 s). `shutdown` ends in `3 × stop_grace + 0.5 s` (3.5 s; the supervisor waits 4 s).
- **The working directory of the shared process** is the parent of the scratch directory of the member (the `scratch_root` of 4.2), not a directory of one member. Each thread gets its own `cwd`.
- **The notifications before a result.** Codex sends the first notifications of a resumed thread (the start statuses of its MCP servers) before the `thread/resume` result (recording `app-server-resume`). A resume thus binds its thread to the member before it sends the request. A driver that leaves removes the binding of its thread, so a new driver of the same member resumes it on the same process.
- **A thread that no driver holds is unloaded (#205).** Codex keeps the old `config` (the bus URL with the old member token) when `thread/resume` names a thread that the process still has loaded. The process thus starts with `-c thread_unload_delay_secs=0`: Codex unloads a thread with no subscription as soon as no turn of it runs, and sends `thread/closed`. A driver that leaves (`shutdown`, a drop, a failed start check) sends `thread/unsubscribe` for its thread, after the `turn/interrupt` of its turns. The request waits while an orphan turn or a late `turn/start` of the thread needs the events of the thread. A deferred request goes out at the latest after the life of a late record (10 × the request limit), so that a result that never comes does not keep the thread loaded. Before each `thread/resume`, the driver sends `thread/unsubscribe` until the result is `notLoaded` (at most the request limit, inside `start_timeout`). Between two checks it waits 200 ms; `thread/closed` or the answer of another `thread/unsubscribe` of the process ends the wait early, its own answer does not. With no subscription the client does not see `turn/started`, so each orphan turn of the thread gets `turn/interrupt` again at each check. A resume that fails with "is closing" waits 200 ms and for the unload again, at most 3 times. At `notLoaded` or `thread/closed`, the late turns, orphans and late `turn/start` records of the thread are forgotten: an unloaded thread runs no turn. This also drops a late `turn/start` with no result. That is safe only because Codex 0.158.0 runs `turn/start`, `turn/interrupt`, `thread/unsubscribe` and `thread/resume` of one thread in the order of the requests, and sends the answer of each one before it starts the next one (`serialization: thread_id` in `app-server-protocol`, the request queues of `message_processor.rs`). So the result of a late `turn/start` reaches the reader before the `notLoaded` answer of a later `thread/unsubscribe`, its turn becomes an orphan, the thread stays loaded until that turn ends, and the unload interrupts it. A Codex that changes this order breaks the guarantee with no error. An error answer to `thread/unsubscribe` fails the resume: the driver never resumes a thread that can still have the old `config`. While a `thread/start` is open, the start statuses of an unknown thread wait (at most 256, and no other notification), and the result routes those of its thread.
- **The start checks.** After `thread/start` or `thread/resume`, the driver waits until the bus sends the start status `ready` or `failed` (at most the request limit), reads each page of `mcpServerStatus/list {threadId}` (at most 32; more pages fail the start), and runs `protocol::mcp_start_check` with the names of the `mcpServer/startupStatus/updated` notifications of the thread (`docs/drivers.md`, #9). Each server but `room` must be `disabled` and must send no start status, and `room` must be `connected`. The events of the thread wait until `SessionReady`, so `SessionReady` is the first event of a thread. `SessionReady` reaches the supervisor before `start` or `resume` returns (the wait has the request limit). With no `model` in the config, the effort is checked against the default model; with no default model, an effort is `InvalidConfig`.
- **A parser error.** The driver keeps the recovery rule of `ThreadParser`: when `is_blocked()`, it sends `Error { kind: Other, recoverable: false }` and the events of `fail_active_turn()`. On a process exit, each thread gets the events of `fail_active_turn()`, then `Exited`. The `TurnRunning` guard is `has_turn()`, together with a flag of the driver from the send of `turn/start` to its result, the early buffer, and the late guard of the thread.
- **A turn that Codex started alone (issue #200).** The parser takes a `turn/started` with no `turn/start` result as a turn that Codex started alone, when no `turn/start` of the driver waits for its result (the early buffer above) and no late record of the thread is open: it sends `TurnStarted` with a new `TurnId`, and the turn ends `TurnCompleted { inputs: [] }` (rule "A turn that the CLI starts by itself"). The same for such a turn that started while a turn of `prompt` ran: it starts when that turn ends. No recording of Codex 0.158.0 shows such a turn; the driver keeps the rule because the protocol permits it. A `prompt` while such a turn is the active turn of the parser (`ThreadParser::active_turn_has_no_input`) writes no `turn/start`. It puts a mark (`EventQueue::flush`) after the `TurnStarted` of that turn in the queue of the member, waits until the forwarder passed each event before the mark to the channel, and then returns `TurnRunning`. The supervisor then sees the `TurnStarted` during the call: it keeps the driver and returns the input with no attempt (section 4.2). The loop of `claim_turn` waits at most `late_wait` (such a turn can start while `prompt` waits for a stale turn), and the flush at most `request_timeout`, so `prompt` stays in its budget (`late_wait + request_timeout`). At that limit, or when the queue dropped that `TurnStarted` in an overflow episode (that turn then gets its overflow interrupt), `TurnRunning` comes with no `TurnStarted` before it, and the supervisor restarts the member as for a late turn (issue #161). Each other turn keeps the earlier behaviour: a turn of a `prompt` gives `TurnRunning` at once with no mark (the supervisor knows it, and does not prompt during it); a late turn and a stale turn send no event, so `prompt` waits for them at most `late_wait` and then returns `TurnRunning` with no `TurnStarted`, and the supervisor restarts the member. Test: `codex_driver.rs`, `a_prompt_in_a_turn_that_codex_started_alone_returns_turn_running_after_its_turn_started` (fake word `alone`, an event channel of one event, so that the forwarder holds the `TurnStarted` when `prompt` comes).
- **Options.** `codex::factory::new_factory_with(CodexOptions)` sets the time limits, the longest line and the budget. `new_factory` uses the defaults.

What M1 implements:

| Item | M1 | Later |
| --- | --- | --- |
| `capabilities`, `list_models`, `start`, `resume`, `prompt`, `shutdown` | Both drivers, and `FakeDriver` | |
| `interrupt`, `steer`, `compact`, `answer_permission`, `set_model`, `set_permission_preset`, `list_sessions` | Return `Unsupported` in the two real drivers. `FakeDriver` implements `interrupt` and `steer`. | M3 |
| `Capabilities` | Each driver reports what its code does in M1: `resume` and `reports_context_usage` are `true`, the others are `false`. | M3 sets the tested values of PRD 6.1 |
| Events | `SessionReady`, `TurnStarted`, `TextDelta`, `ToolCall`, `ToolResult`, `Usage`, `TurnCompleted`, `Error`, `Exited`. A provider-initiated `Compacted` is sent and the supervisor only logs it. | `PermissionRequest`, `PermissionClosed` in M3 |
| `PermissionPreset` | `FullAuto` only. `start` with a different preset returns `Unsupported`. | M3 |

**Interim rule for M1 (decided).** M1 has no approvals tray. Thus each agent runs on Full auto. The hub writes `full_auto` to `members.permission_preset`, the UI shows the Full auto warning badge on each agent, and `LaunchConfig` carries the preset. M3 adds the other presets and the tray, with no change to the trait. The default preset of the product stays "Edit in worktree" (PRD 6.4).

**Interim rule for M1 (from issue #25).** A member starts only when its provider is in the state `Subscription`. The API-key fallback of PRD 5 (e) is M4.

## 3. Store

### 3.1 The first real migration

`migrations/0002_m1_core.sql` creates these tables. Its short version is reserved. Each later migration has a UTC timestamp version and comes from `pnpm migration:new` (`AGENTS.md`, "Parallel work"). Each table has all the columns of PRD 10, so that M2 and M3 need few `ALTER TABLE` steps. Columns that M1 does not write keep their default or `NULL`.

| Table | Writer | Columns added to PRD 10 | M1 notes |
| --- | --- | --- | --- |
| `rooms` | hub | none | `settings_json` is `{}` |
| `members` | hub | `status_json TEXT NOT NULL DEFAULT '{}'` (`error` and `route` of `MemberStatus`) | `permission_preset` is `full_auto` for an agent. `token_hash` stays `NULL` (section 5.1). |
| `messages` | hub | none | |
| `deliveries` | hub | `input_id TEXT` | |
| `sessions` | supervisor | `route TEXT` | A row is written at the first `TurnStarted` (PRD 6.1). |
| `turns` | supervisor | none | `trigger` is `start`, `delivery`, or `cli` for a turn that the CLI started by itself (#195; its `input` is empty) |
| `turn_events` | supervisor | none | Text deltas are joined before the write |
| `child_processes` | process | New table | Section 4.5 |

```sql
CREATE TABLE child_processes (
  id            TEXT PRIMARY KEY,
  owner         TEXT NOT NULL,     -- a member id, or 'provider:<provider id>' for a shared process or a CLI run of a refresh
  marker        TEXT NOT NULL,     -- random, also in the environment of the child
  pid           INTEGER,           -- NULL between the marker write and the start
  pgid          INTEGER,
  started_at_us INTEGER,           -- start time of the process from the OS, microseconds
  executable    TEXT,              -- for the log only. It is not a part of the identity check.
  descendants_json TEXT NOT NULL DEFAULT '[]',  -- [{pid, started_at_us}], written during a turn
  recorded_at   INTEGER NOT NULL,
  ended_at      INTEGER,           -- NULL while the child lives, and after a crash of the core
  end_reason    TEXT               -- exited | stopped | swept
);
```

Beyond PRD 10, the migration gives each text primary key `NOT NULL`, gives `members.launch_env` the default `native` with `NOT NULL`, adds the foreign keys `deliveries (room_id, seq) REFERENCES messages` and `messages (room_id, reply_to) REFERENCES messages`, adds the unique index `one_open_session` (one session with no `ended_at` for each member), and adds the indexes `sessions_by_member`, `deliveries_by_input`, `turns_by_state` and `child_processes_open` for the queries of section 3.3. It has no `CHECK` on the text columns of the enums: a new value of an enum then needs no rebuild of a table.

Tables that wait: `routing_decisions`, `room_events`, `templates` (M2), `approvals` (M3). The key-value table `app_meta` of the scaffold holds settings such as `cli.path.<provider id>`, and the heartbeat time under the key `process.heartbeat` (milliseconds, as decimal text).

### 3.2 One writer

SQLite has one writer at a time. The store makes this structural:

- `Store` has two pools. The **write pool** has one connection. The **read pool** has four. A write never gets `SQLITE_BUSY`.
- Each write to `rooms`, `members`, `messages` and `deliveries` is a method of `HubWriter`. `Store::take_hub_writer` returns the value one time. A second call returns `StoreError::HubWriterTaken`. `HubWriter` is not `Clone`, and each method takes `&mut self`. Only the hub task holds it.
- `SupervisorStore` and `ProcessLog` are `Clone`. They write only their own tables.
- `tests/architecture.rs` fails if an `INSERT`, `REPLACE`, `UPDATE` or `DELETE` on a hub table occurs outside `store/hub.rs`. SQL is text, so it reads each string literal as the compiler decodes it (a `\` at the end of a line joins the lines), with SQL comments removed, and it finds a statement at the start of a string, after `;`, or after the `)` of a `WITH` clause. It also finds a quoted table name, a `main.` prefix, an alias, `INDEXED BY`, a statement after `BEGIN` (a trigger) or `EXPLAIN`, and `\x` and `\u{..}` escapes. To keep prose out ("delete from messages failed"), it needs the word that SQL puts after the table: `(`, `{`, `VALUES`, `SELECT`, `DEFAULT` or `WITH` after `INSERT INTO t`; `{`, or `SET` and then a name and `=`, `(`, `{`, a quoted name or the end of the string, after `UPDATE t`; the end, `;`, `{`, `WHERE`, `RETURNING`, `ORDER` or `LIMIT` after `DELETE FROM t`. A `{` is a placeholder of `format!`, and the end of the string is the usual start of a `QueryBuilder`. Prose with the form of a statement still gives a hit, for example `.context("delete from messages")`, `"delete from deliveries where the room is gone"`, `"update members set status = idle"`, and with a placeholder `"insert into rooms {failed}"`, `"update members {member} failed"`, `"delete from rooms {id}: not found"`, also `"update members set"` and `"insert into messages with the same seq"`: use other words in such a text. Do not build the SQL of a hub write from pieces outside `store/hub.rs`: the check cannot see that.

### 3.3 The store API

Each method is one transaction. `StoreResult<T>` is `Result<T, StoreError>`.

```rust
impl Store {
    pub async fn open(path: &Path) -> Result<Self>;                    // scaffold
    pub fn take_hub_writer(&self) -> StoreResult<HubWriter>;
    pub fn supervisor(&self) -> SupervisorStore;
    pub fn process_log(&self) -> ProcessLog;

    // Reads. Any task can call them.
    pub async fn rooms(&self) -> StoreResult<Vec<Room>>;
    pub async fn room(&self, id: &RoomId) -> StoreResult<Option<Room>>;
    pub async fn members(&self, room: &RoomId) -> StoreResult<Vec<Member>>;
    pub async fn member(&self, id: &MemberId) -> StoreResult<Option<Member>>;
    /// Messages with `seq > after`, in order. `after: None` gives the last `limit` messages.
    pub async fn messages(&self, room: &RoomId, after: Option<Seq>, limit: u32,
                          from: Option<&MemberId>) -> StoreResult<Vec<Message>>;
    pub async fn deliveries(&self, room: &RoomId, seq: Seq) -> StoreResult<Vec<Delivery>>;
    pub async fn pending_counts(&self, room: &RoomId) -> StoreResult<Vec<(MemberId, u32)>>;
    /// `room`, `members` and `pending_counts` in one read transaction (`get_room`).
    pub async fn room_snapshot(&self, id: &RoomId) -> StoreResult<Option<RoomRows>>;
    pub async fn setting(&self, key: &str) -> StoreResult<Option<String>>;
    /// The `in_turn` deliveries of the member with their messages, in seq order.
    /// The hub reads the depths of the open inputs from them after a restart.
    pub async fn in_turn_deliveries(&self, member: &MemberId) -> StoreResult<Vec<(Delivery, Message)>>;
    /// The recipient of each `failed` delivery of the messages `first..=last`.
    /// `read_messages` fills `failedFor` with one read.
    pub async fn failed_deliveries(&self, room: &RoomId, first: Seq, last: Seq)
        -> StoreResult<Vec<(Seq, MemberId)>>;
}

impl HubWriter {
    /// Startup. Each delivery in `in_turn` goes to `pending` with `attempts + 1`,
    /// or to `failed` at `MAX_DELIVERY_ATTEMPTS`, and its input ID is cleared. Each
    /// agent member that is not removed, of a room that is not closed, gets the
    /// status `starting` with no error and no route.
    pub async fn recover(&mut self) -> StoreResult<RecoveryReport>;
    pub async fn create_room(&mut self, room: &Room, members: &[Member]) -> StoreResult<()>;
    /// Reads and increments `rooms.next_seq`, inserts the message and one `pending`
    /// delivery for each recipient. One transaction.
    pub async fn append_message(&mut self, draft: &NewMessage, recipients: &[MemberId])
        -> StoreResult<Message>;
    /// Sets each `pending` delivery of the member to `in_turn` with this input.
    /// Returns the deliveries with their messages, in `seq` order. Returns nothing
    /// when the room is not `running`.
    pub async fn claim_deliveries(&mut self, member: &MemberId, input: &InputId)
        -> StoreResult<Vec<(Delivery, Message)>>;
    pub async fn finish_inputs(&mut self, member: &MemberId, inputs: &[InputId],
                               turn: Option<&TurnId>, outcome: InputOutcome)
        -> StoreResult<Vec<Delivery>>;
    pub async fn set_member_status(&mut self, member: &MemberId, status: &MemberStatus)
        -> StoreResult<()>;
    /// M1 has no command for it. The tests of the hub close a room with it (rule 1).
    pub async fn set_room_state(&mut self, room: &RoomId, state: RoomState) -> StoreResult<()>;
}

pub enum InputOutcome { Done, Retry { count_attempt: bool } }
pub struct NewMessage {
    pub room_id: RoomId, pub from: MemberId, pub to: Vec<MemberId>, pub kind: MessageKind,
    pub body: String, pub reply_to: Option<Seq>, pub depth: u32, pub urgent: bool,
    pub routing_state: RoutingState, pub sent_in_turn: Option<TurnId>,
}
pub struct RecoveryReport { pub reset_to_pending: u32, pub failed: u32 }
pub struct RoomRows { pub room: Room, pub members: Vec<Member>, pub pending: Vec<(MemberId, u32)> }
pub enum StoreError {
    Database(sqlx::Error), NotFound(String), Conflict(String), HubWriterTaken, Corrupt(String),
    NotImplemented,   // the stubs of wave 0 return it; permanent, so that #57 edits only its files
}

pub struct SessionRow {
    pub id: SessionRowId, pub member: MemberId, pub vendor: SessionId, pub origin: SessionOrigin,
    pub route: Option<Route>, pub started_at: UnixMillis, pub ended_at: Option<UnixMillis>,
}
pub struct NewTurn { pub id: TurnId, pub member: MemberId, pub session: SessionRowId,
                     pub trigger: TurnTrigger, pub input: String }   // state `running`
pub struct TurnUsage { pub context_tokens: u64, pub context_window: Option<u64>,
                       pub input_tokens: u64, pub output_tokens: u64 }
pub struct ChildRow {
    pub id: String, pub owner: String, pub marker: String, pub pid: Option<u32>, pub pgid: Option<u32>,
    pub started_at_us: Option<i64>, pub executable: Option<String>, pub descendants: Vec<ProcessIdentity>,
    pub recorded_at: UnixMillis, pub ended_at: Option<UnixMillis>, pub end_reason: Option<EndReason>,
}
pub struct TurnRow {
    pub id: TurnId, pub member: MemberId, pub session: SessionRowId, pub trigger: TurnTrigger,
    pub state: TurnState, pub input: String, pub usage: Option<TurnUsage>,
    pub started_at: UnixMillis, pub ended_at: Option<UnixMillis>,
}
pub struct TurnEventRow { pub turn: TurnId, pub idx: u32, pub kind: TurnEventKind, pub payload: serde_json::Value }

impl SupervisorStore {
    pub async fn open_session(&self, member: &MemberId, vendor: &SessionId,
                              origin: SessionOrigin, route: Route) -> StoreResult<SessionRowId>;
    pub async fn open_session_of(&self, member: &MemberId) -> StoreResult<Option<SessionRow>>;
    pub async fn end_session(&self, id: &SessionRowId) -> StoreResult<()>;
    pub async fn begin_turn(&self, turn: &NewTurn) -> StoreResult<()>;
    /// The turn is a turn that the CLI started by itself (#195): trigger `cli`, input ''.
    pub async fn mark_cli_turn(&self, turn: &TurnId) -> StoreResult<()>;
    pub async fn end_turn(&self, turn: &TurnId, stop: StopReason, usage: Option<&TurnUsage>)
        -> StoreResult<()>;
    pub async fn append_turn_event(&self, turn: &TurnId, idx: u32, kind: TurnEventKind,
                                   payload: &serde_json::Value) -> StoreResult<()>;
    /// Startup. Each turn in `running` goes to `interrupted`.
    pub async fn close_open_turns(&self) -> StoreResult<u32>;
    /// Reads for the tests of the supervisor and of the startup.
    pub async fn turns_of(&self, member: &MemberId) -> StoreResult<Vec<TurnRow>>;
    pub async fn turn_events(&self, turn: &TurnId) -> StoreResult<Vec<TurnEventRow>>;
}

impl ProcessLog {
    pub async fn record_spawning(&self, owner: &str, marker: &str) -> StoreResult<String>;
    pub async fn record_started(&self, id: &str, pid: u32, pgid: u32, started_at_us: i64,
                                executable: &str) -> StoreResult<()>;
    pub async fn record_descendants(&self, id: &str, descendants: &[ProcessIdentity]) -> StoreResult<()>;
    pub async fn record_ended(&self, id: &str, reason: EndReason) -> StoreResult<()>;
    pub async fn open_children(&self) -> StoreResult<Vec<ChildRow>>;
    pub async fn prune_ended(&self, before: UnixMillis) -> StoreResult<u64>; // deletes the rows that ended before `before` (#169)
    pub async fn heartbeat(&self, now: UnixMillis) -> StoreResult<()>;
    pub async fn last_heartbeat(&self) -> StoreResult<Option<UnixMillis>>;
}
```

`rooms.next_seq` is read and incremented in the transaction that inserts the message. A failed transaction leaves it as it was. This, with the one hub task, gives a `seq` with no gaps.

Rules of the store methods that the signatures do not show:

- **Errors.** A unique constraint gives `Conflict`, and a foreign key gives `NotFound`. Each text names the true cause. `create_room` refuses a member whose `room_id` is not the ID of the room with `Conflict`, and writes nothing. `append_message` refuses a sender or a recipient that is not a member of the room with `NotFound`.
- **Only the rows that the call changes.** `claim_deliveries` returns only the deliveries that it set to `in_turn`. A second claim with the same input ID does not return the deliveries of the first claim again. `finish_inputs` changes only deliveries of the member in `in_turn`, so a second call for the same inputs, also a second `Done` with another turn ID, changes nothing and returns nothing.
- **Size limit.** One `claim_deliveries` takes the pending deliveries of the member in `seq` order while the sum of their body bytes (UTF-8) stays at or below `MAX_TURN_INPUT_BYTES` (64 KiB, section 4.2). It always takes the first one, also when that body alone is larger. The rest stays `pending`, and the supervisor claims it with its next claim after the turn. The hub computes the pending count and the depth from the claimed deliveries only, so it needs no change. Until PR #92 adds the constant to `model`, the store has a private copy with a `TODO(#92)`.
- **The first end stays.** `end_turn`, `end_session` and `ProcessLog::record_ended` change nothing on a row that already ended, and return `Ok`. A turn thus keeps the state and the usage of its first end, and `close_open_turns` does not touch it.
- **Transactions.** Each write transaction starts with `BEGIN IMMEDIATE`, so a transaction that reads first cannot fail with `SQLITE_BUSY_SNAPSHOT` at its first write, also when a second process opens the file.
- **Query plans.** `pending_counts` runs for each post, so it starts from the members of the room and reads only their `pending` deliveries through `deliveries_by_recipient`. A test checks its plan. `claim_deliveries`, `finish_inputs` and `in_turn_deliveries` use `deliveries_by_recipient`. `messages`, `deliveries` and `failed_deliveries` use the primary keys. `turns_of` and `turn_events` are reads for tests: `turns_of` scans `turns`. Add an index on `turns(member_id)` with a migration when the UI reads turns.

## 4. Actors and channels

```
 UI (webview)
   |  Tauri commands                         ^ Tauri events
   v                                         |
 commands.rs ---------------------------> EventSink <----------------+
   |        \                                ^                      |
   | reads   \ HubCommand (mpsc 256)         | UiEvent              | UiEvent
   v          v                              |                      |
 Store <--- Hub actor (one task, HubWriter) -+                      |
   ^          |  ^                                                  |
   |          |  | HubCommand: claim, finish, status                |
   |  SupervisorLink (wake, member_added: never blocks)             |
   |          v  |                                                  |
   |        Supervisor manager --- MemberCommand (mpsc 32) --> Member actor (one for each agent)
   |                                                           |   ^
   |  sessions, turns, turn_events                             |   | DriverEvent (mpsc 256)
   +-----------------------------------------------------------+   |
                                                 AgentDriver calls v   |
 Bus MCP server (axum, rmcp) -- HubCommand::Post --> Hub      Driver tasks (reader, writer)
        ^                                                          |  stdin, stdout
        +------------------- HTTP on 127.0.0.1 ------------------ CLI process
```

No cycle of waits exists. The hub waits only for the store. The member actors and the bus wait for the hub. The hub signals the supervisor through `SupervisorLink`, which never blocks.

Constants of the code (one source each): `HUB_CHANNEL_CAPACITY = 256` (`hub`), `MEMBER_INBOX_CAPACITY = 32` (`supervisor`), `EVENT_CHANNEL_CAPACITY = 256` (`drivers`), `QUIT_GRACE = 3 s` and `CHILD_MARKER_VAR` (`process`), `WATCHDOG_ARG = "--watchdog"` (`process::watchdog`), `PROBE_LIMIT = 10 s` (`cli_env`), `READ_MESSAGES_LIMIT = 200` (`commands`), `SERVER_NAME = "room"` (`bus_mcp`). Small helpers: `ProcessFacts::identity()`, `Machine::open_session()`.

### 4.1 Hub (`hub/mod.rs`)

```rust
pub type Reply<T> = oneshot::Sender<Result<T, HubError>>;

pub enum HubCommand {
    CreateRoom { spec: NewRoom, reply: Reply<RoomSnapshot> },
    Post { origin: PostOrigin, draft: MessageDraft, reply: Reply<PostReceipt> },
    ClaimDeliveries { member: MemberId, input: InputId, reply: Reply<Option<TurnBatch>> },
    FinishInputs { member: MemberId, inputs: Vec<InputId>, turn: Option<TurnId>,
                   outcome: InputOutcome, reply: Reply<()> },
    SetMemberStatus { member: MemberId, status: MemberStatus, reply: Reply<()> },
    Shutdown { reply: oneshot::Sender<()> },
}

/// Who sends. The bus derives `Member` from the token. The UI command gives `Human`.
pub enum PostOrigin { Human { room: RoomId }, Member(MemberId) }

/// What the supervisor needs to write one turn input (PRD 7.4).
pub struct TurnBatch {
    pub room_name: String,
    pub recipient_name: String,
    pub items: Vec<TurnItem>,                 // in seq order
    pub roster: Option<Vec<RosterEntry>>,     // Some only when the roster changed. M1: always None.
}
pub struct TurnItem {
    pub seq: Seq, pub from_name: String, pub from_kind: MemberKind,
    pub kind: MessageKind, pub reply_to: Option<Seq>, pub body: String,
}
pub struct RosterEntry { pub name: String, pub role: String, pub kind: MemberKind }

/// The link from the hub to the supervisor. Each method returns at once.
pub trait SupervisorLink: Send + Sync {
    /// A new agent member exists in a running room.
    fn member_added(&self, member: MemberId);
    /// The member can have pending deliveries.
    fn wake(&self, member: MemberId);
}

/// `Display` is the text of section 5.3.
pub enum HubError {
    RoomClosed, UnknownMember { name: String, members: Vec<String> }, EmptyBody,
    BodyTooLarge { bytes: usize, limit: usize }, AllNotAllowed, UnknownReplyTo(Seq),
    InvalidArguments(String),
    NoRecipient,                 // the human sent an empty `to` (step 2 below)
    KindNotAllowed(MessageKind), // an agent or the human sent `system`: only the app makes it (PRD 9)
    InvalidRoom(String),         // a `NewRoom` that is not valid; the text says why
    RoomNotFound(RoomId), MemberNotFound(MemberId),
    Store(StoreError), Stopped,
}

#[derive(Clone)]
pub struct HubHandle { tx: mpsc::Sender<HubCommand> }
impl HubHandle {
    /// A handle and the receiver of its commands. `spawn_hub` and tests use it.
    pub fn channel(capacity: usize) -> (HubHandle, mpsc::Receiver<HubCommand>);
    pub async fn create_room(&self, spec: NewRoom) -> Result<RoomSnapshot, HubError>;
    pub async fn post(&self, origin: PostOrigin, draft: MessageDraft) -> Result<PostReceipt, HubError>;
    pub async fn claim_deliveries(&self, member: MemberId, input: InputId) -> Result<Option<TurnBatch>, HubError>;
    pub async fn finish_inputs(&self, member: MemberId, inputs: Vec<InputId>, turn: Option<TurnId>,
                               outcome: InputOutcome) -> Result<(), HubError>;
    pub async fn set_member_status(&self, member: MemberId, status: MemberStatus) -> Result<(), HubError>;
    pub async fn shutdown(&self);
}

pub fn spawn_hub(writer: HubWriter, store: Store, link: Arc<dyn SupervisorLink>,
                 events: Arc<dyn EventSink>) -> (HubHandle, JoinHandle<()>);   // hub/actor.rs
```

The hub task owns the `HubWriter` and keeps no cache. Each command reads the rows that it needs from the store before its write. The hub is the only writer of the hub tables, so these reads are current, a failed write leaves no stale state, and a new hub on the same database continues from the rows. After the commit a command does no step that can fail: it emits, wakes and then answers, with the values that it read before the write and the rows that the write returned. `HubHandle::channel(capacity)` returns a handle with its receiver, so that a test can answer commands by hand. It handles one command at a time. For `Post` it does these steps in this order:

1. Check the draft (`hub/validate.rs`): room state, kind, body (the body rule of section 5.3), each recipient name, `reply_to`.
2. Decide the routing (`hub/routing.rs`, a pure function): rule 1, 2 or 3 of PRD 7.2. M1 has no moderator, so a draft from an agent with an empty `to` and a kind that is not `fyi` is stored with `needs_routing` and gets no delivery (rule 5). The human's command rejects an empty `to` (`HubError::NoRecipient`).
3. Compute `depth`: 0 for the human. For an agent: 1 plus the highest depth of the messages that its deliveries in `in_turn` carry. With no such delivery: 1 plus the highest depth of the input messages of its last delivery turn, or 1 when it had none (PRD 7.1, issue #195; a turn that the CLI started by itself sends at the depth of the delivery turn before it). The hub keeps that depth for each member in memory: a finish with `Done` or a counted `Retry` sets it (the agent got the messages), and a retry with no attempt does not. A new hub starts with none: a turn with no input message needs a live agent process, and no agent process outlives the core. M1 leaves `sent_in_turn` empty: the hub does not know the turn ID while the turn runs, and nothing in M1 reads the column.
4. `append_message`: the message and its deliveries, in one transaction.
5. Emit `UiEvent::MessageAppended` and `UiEvent::MemberChanged` for each recipient (the pending count). Call `link.wake` for each recipient. Then answer the caller. Each command does its effects before its answer, so a caller that has the answer knows that the events and the signals of its command are out.

Step 4 comes before step 5. This is the rule "a message is committed before any delivery for it is attempted".

Steps 1 to 3 are pure functions (#59). The doc comments in the two files give each rule:

```rust
// hub/validate.rs
pub const MAX_ROOM_NAME_CHARS: usize = 80;
pub fn validate_new_room(spec: &NewRoom, existing_room_names: &[String]) -> Result<(), HubError>;
pub fn validate_draft(draft: &MessageDraft, room: &Room, sender: &Member, roster: &[Member])
    -> Result<CheckedDraft, HubError>;
pub struct CheckedDraft { /* private: only validate_draft makes one */ }
impl CheckedDraft {   // room(), from(), from_kind(), kind(), body(), reply_to()
    pub fn to(&self) -> Vec<MemberId>;   // the `to` of the message row
    pub fn to_human(&self) -> bool;      // `to` names the human (section 5.2, `to_human`)
}

// hub/routing.rs
pub struct Routing { pub recipients: Vec<MemberId>, pub routing_state: RoutingState }
pub fn route(draft: &CheckedDraft) -> Result<Routing, HubError>;
pub fn depth(sender: &Member, depths_of_input_messages: &[u32]) -> u32;
impl CheckedDraft { pub fn into_new_message(self, routing: &Routing, depth: u32) -> NewMessage; }
```

Rules that the PRD does not give:

- A name of `to` loses one leading `@`, then must be the exact name of an active member of the room, or `all`. No case folding: a name in another case or with a look-alike character is unknown. The error repeats the name escaped and cut to 48 characters.
- The sender's own name is ignored before the routing. A `to` with only the sender is thus an empty `to`. A name two times gives one entry. `all` expands to the active agents, in roster order.
- The human is a valid name in `to`. The message row has the human in `to`, with the state `addressed`, but the human gets no delivery: the human has no turn and reads the log. Thus `delivered_to` does not name the human, and `CheckedDraft::to_human()` gives the `to_human` of the `send` result (section 5.2). PRD 7.2, rule 3 says the same.
- The body rule is the rule of section 5.3, in its order and with each of its limits (the bytes, the refused characters, no visible character, the hidden characters of one row and of the whole body). Section 5.3 is the reference.
- A sender that is removed or is not in the room gets `MemberNotFound`. Only the app makes `system` messages: an agent and the human both get `KindNotAllowed`.
- A room name follows the rules of section 5.3 for a room name (its characters, its hidden limits and `MAX_ROOM_NAME_CHARS`). The unique check compares the key of section 5.3, which folds the case. Section 5.3 is the reference. Each agent has a provider ID that is not empty. An error text repeats a repository path cut to 200 characters.

`FinishInputs` maps a completed turn to delivery states (section 10, item 7): `Done` sets `done` and the turn ID. `Retry { count_attempt: true }` sets `pending` and adds one attempt, and sets `failed` at the third attempt. `Retry { count_attempt: false }` sets `pending` only. After a retry the hub calls `link.wake` when the member has a `pending` delivery: the returned ones, or ones that came during the turn. After `Done` the hub does not wake: the supervisor claims again itself. When a delivery goes to `failed`, the hub emits `MessageAppended` again for its message, with `failedFor` (each recipient whose delivery of that message is `failed`). When one call fails the deliveries of several messages, the hub emits `MessageAppended` for each of them in `seq` order, then one `MemberChanged` with the new pending count.

`ClaimDeliveries` builds the `TurnBatch` from the claimed rows. No `await` separates the commit of a claim from its answer, so an error answer always means that the hub claimed nothing. `Shutdown` closes the queue: the hub handles each command that is already in it, answers each `Shutdown`, and stops. Then each call of the handle gives `HubError::Stopped`.

**Who returns a claimed input.** A claim sets deliveries to `in_turn` under an `InputId` that the member actor made (`Effect::Claim(id)`). The rule: while the app runs, no delivery stays `in_turn` with no owner. The member actor owns each input from the moment it sends `ClaimDeliveries` until a `FinishInputs` names that input. The hub cannot know what happens to an answer after it sent it, so the duty is the actor's in each case:

| Case | Who returns the deliveries |
| --- | --- |
| The turn of the input completes or fails | The actor: `FinishInputs` with the outcome of the turn (section 4.2). At an exit of the process, the attempt counts only when the turn began (`TurnStarted`); a prompt that the process never ran returns with no attempt counted (issue #150). `TurnRunning` from `prompt` also returns the inputs with no attempt counted (issue #161). |
| The claim gives an error | Nobody: the hub claimed nothing. Exception: `Stopped`, when the hub task ended. Then the core stops, and the next startup runs `recover`. |
| A claim future that is dropped | It does not occur while the actor runs: the actor never drops a claim future (section 4.2, "The member actor"). It awaits the answer in the step of the `Claim` effect, with no time limit, because the hub always answers or stops. Only the end of the actor task drops one (the next two rows). If the hub sees the dropped reply, it returns the deliveries at once: `pending` with no attempt counted, `MemberChanged`, then `wake`. |
| A `TurnBatch` that the actor does not prompt | One case only: `Claimed` waits in the queue of the actor behind the inputs that were already in it, and it comes before each new command or event. Failed effects whose backoff ended can come before it, and they change no state. The `Exited` of a poisoned driver comes directly after the result of its dropped call, so before a `Claimed` that the step of that result queued: then the member is `starting` (or `error` at the restart bound), and the machine returns that batch with `FinishInputs(Retry { count_attempt: false })` at once. The agent never got it, so no attempt is counted. |
| The actor stops (`Shutdown`) with a turn open | The actor: its `FinishInputs(Retry { count_attempt: false })` names the open input. The actor handles `Shutdown` only between steps, so no claim future is open then. An open claim of the machine at that time is a claim that failed and waits for its backoff: the hub claimed nothing, and the finish of its input changes nothing. |
| The actor task ends with no `Shutdown` (a panic) | The manager: a cleanup task reads `Store::in_turn_deliveries(member)`, sends `FinishInputs(Retry { count_attempt: true })` for each input ID that it finds, and then sets the member to `error` (`Other`). It tries again after the backoff delay until both succeed. No new actor starts by itself: a Retry of the user starts one, after the cleanup. Each panic in a turn counts one attempt, so a delivery that makes the actor panic is `failed` at the third time. |
| `Core::abort`, a crash or a kill of the core, or an actor that the manager aborts at the end of its shutdown limit | The next startup: `HubWriter::recover`. |
| A member is removed (M2) | The command that removes it returns its `in_turn` deliveries. M1 removes no member. |

`FinishInputs` for an input with no `in_turn` delivery changes nothing and sends nothing. Thus an actor that is not sure if it owns an input sends the finish. A failed finish changed nothing (one transaction): the actor sends it again (section 4.2, "Effect results"). After a `Retry` the hub wakes the member when it has a `pending` delivery, so the returned deliveries get a new turn.

### 4.2 Supervisor (`supervisor/mod.rs`)

```rust
pub enum SupervisorCommand {
    MemberAdded(MemberId),
    Wake(MemberId),
    Retry { member: MemberId, reply: oneshot::Sender<Result<(), SupervisorError>> },
    Shutdown { reply: oneshot::Sender<()> },
}

/// The inbox of one member actor.
pub enum MemberCommand { Wake, Retry, Shutdown { reply: oneshot::Sender<()> } }

#[derive(Clone)]
pub struct SupervisorHandle { tx: mpsc::UnboundedSender<SupervisorCommand> }
impl SupervisorLink for SupervisorHandle { /* sends MemberAdded and Wake */ }
impl SupervisorHandle {
    pub async fn retry(&self, member: MemberId) -> Result<(), SupervisorError>;
    pub async fn shutdown(&self);
}

pub struct SupervisorDeps {
    pub store: Store,
    pub hub: HubHandle,
    pub providers: Arc<ProviderService>,      // section 6
    pub bus: Arc<dyn BusEndpoints>,           // section 5.1
    pub spawner: Arc<dyn ProcessSpawner>,
    pub events: Arc<dyn EventSink>,
    pub scratch_root: PathBuf,                // the core creates it with mode 0700
    pub core_token: CoreToken,                // see 4.4
}
/// Makes the channel first, so that the hub can get the link before the manager runs.
pub fn supervisor_channel() -> (SupervisorHandle, mpsc::UnboundedReceiver<SupervisorCommand>);
pub fn spawn_supervisor(rx: mpsc::UnboundedReceiver<SupervisorCommand>, deps: SupervisorDeps)
    -> JoinHandle<()>;                                                   // supervisor/manager.rs
/// The same with options. `spawn_supervisor` gives `SupervisorOptions::default()`.
pub fn spawn_supervisor_with(rx: mpsc::UnboundedReceiver<SupervisorCommand>, deps: SupervisorDeps,
                             options: SupervisorOptions) -> JoinHandle<()>;   // supervisor/manager.rs
pub struct SupervisorOptions {
    pub clock: Arc<dyn Clock>,                // TokioClock; tests give a ManualClock
    pub limits: Limits,   // start 60 s, prompt 30 s, driver shutdown 4 s, finish flush 0.5 s, shutdown 4.5 s
}
impl SupervisorOptions { pub fn new(clock: Arc<dyn Clock>, limits: Limits) -> Self; }
// supervisor/actor.rs
pub trait Clock: Send + Sync { fn now(&self) -> Duration; fn sleep_until(&self, deadline: Duration) -> Sleep; }
```

Tests give the real `ProviderService` with `ProviderOptions::for_fake_providers` (section 6): the supervisor has no seam of its own.

The **manager** owns a map from `MemberId` to the inbox of a member actor. It keeps the task of each member actor in a `tokio::task::JoinSet` that is a part of the manager task, so that an abort of the manager task (`Core::abort`) also aborts each actor. No actor task is started with a plain `tokio::spawn` that nobody owns. Each actor holds a `CoreToken` of the core (section 4.4) for its whole life, so that `Core::abort` returns only when each actor has stopped: an aborted task stops only at its next poll, and the abort of a `JoinSet` does not wait for that. The manager gets the token from `SupervisorDeps` (a field that the owner adds: see the note of section 4.4). It starts an actor on `MemberAdded`, and at startup for each agent member of a running room (a failed read of the rooms is tried again after the backoff delay). The command channel is unbounded because each command is a small signal and the hub must never wait for it. `Wake` and `Retry` are level-triggered: the manager sets a flag of the actor and then puts the command in its inbox with `try_send`, and the actor reads both flags at each `Wake` or `Retry` that it takes. A `try_send` fails with "full" only while the inbox holds commands that the actor did not take yet, so the actor reads the flag at one of them: a full inbox loses no signal. `Retry` answers `Ok` when an actor runs or a stopped actor can start again (see "An actor task that ends with no `Shutdown`" below), else `UnknownMember`. A `Retry` for an actor task that ended before the manager handled its end is kept for that end. `Shutdown` sends `Shutdown` to each actor at the same time, waits for the answers with `Limits::shutdown`, aborts the actors that did not end, waits until each task of the `JoinSet` has ended, answers, and ends.

**An actor task that ends with no `Shutdown`** (a panic) leaves its claimed inputs with no owner. The manager starts a cleanup task (in the `JoinSet`, with a token): it revokes the bus token of the member, reads `Store::in_turn_deliveries(member)`, sends `FinishInputs(Retry { count_attempt: true })` for their input IDs, and sets the member to `error` (`Other`, a fixed text). It tries again after the backoff delay until both succeed. No new actor starts by itself, so a panic cannot loop. `Retry` of the user starts a new actor after the cleanup ended (a `Retry` during the cleanup is kept). A new actor whose stored state is not `starting` sends `starting` first. A cleanup task that panics keeps the member stopped until the next startup.

A **member actor** owns one `Box<dyn AgentDriver>`, the receiver of its events, and its state machine. It is the only code that calls that driver. Its loop is a `select!` over the inbox, the driver events, the pending driver call and its timers. The rules of the actor (`supervisor/actor.rs`):

- **Effects in order.** The actor does the effects of one step in order, and gives the next input only after the last effect of the step.
- **A driver call** (`Start`, `Resume`, `PromptFirstTurn`, `Prompt`) is issued in its effect: the actor polls the call one time there, so that no event that it reads later can come before the call (section 2.2, "Calls after `Exited`"). A call that does not end at once is the pending call, and its result is a later input. **When a call ends** (also at that first poll), the actor first gives each event that is in the channel (`try_recv`, at most the capacity of the channel), then the result (issue #195): an event that the driver sent before its call returned comes first. While a call is pending, the actor reads the driver events and handles each command. `Start` and `Resume` are one pending call: `ProviderService::ready`, `BusEndpoints::issue`, the `LaunchConfig`, the event channel, `create`, then `start` or `resume`, all in `Limits::start`. `prompt` has `Limits::prompt`. A call that does not end in its limit is dropped and gives `DriverError::Timeout`. **A dropped call poisons its driver** (section 2.2, "A dropped call"): the actor gives the result, and directly after its step (before the inputs that this step queued, and after the events that it drained before the result) `Driver(Exited { code: None })`, so that the machine drops the driver and starts again or goes to `error` by its own rules. The actor calls nothing but `shutdown` on that driver. It gives that `Exited` only while the poisoned driver is still its driver: when the process also exited during the call, the machine already acted on that exit at the result, and a second `Exited` would stop the launch of the next driver.
- **A hub or store effect** is awaited in its step. **The actor never drops a claim future while it runs**: a claim has no time limit, because the hub always answers or stops (`HubError::Stopped`). Thus `Claimed` comes before each new command or event (section 4.1, the row of a batch that is not prompted), and section 4.1 has no abandoned claim while the actor runs. A failure gives `EffectFailed(effect)` after the backoff delay. A failed record of the transcript (`BeginTurn`, `EndTurn`, `Transcript`) waits at most one time for each kind, because the machine only logs it.
- **Sessions.** `OpenSession` for the vendor session of the open row is a success (it can come again after a failure); the actor uses that row. `EndSession { vendor, .. }` ends the open row of `vendor` in one statement (`SupervisorStore::end_open_session`), and with no open row of `vendor` it succeeds and writes nothing (issue #306). `BeginTurn` uses only the open row of the session that the machine has open; with no such row the turn row is not written.
- **`ShutdownDriver`** first sends each `FinishInputs` that waits for its backoff once more, with no later try, all in `Limits::finish_flush` (0.5 s). `Limits::shutdown` (4.5 s) counts from the moment when the manager takes `Shutdown`, and covers the whole step of `Shutdown` of each actor: the step that runs when the command comes, the `EndTurn` and the `FinishInputs` of the shutdown (they have no limit of their own), this flush, and `shutdown` of the driver (`Limits::driver_shutdown`, 4 s). In the normal case the flush and the driver shutdown fit in it. When they do not, the manager aborts the actor: its driver is dropped and killed, not shut down, its token stays valid until `BusServer::stop`, and the next startup recovers its inputs (section 4.1, the last rows).
- **`DropDriver` and `ShutdownDriver`** drop a pending call first, then call `shutdown` with `Limits::driver_shutdown` while they drain (and discard) the events of that driver, then call `BusEndpoints::revoke`, then drop the driver. Each launch issues a new token, so an old bus URL does not work after a restart. `ShutdownDriver` then answers the `Shutdown` command, and the actor ends.
- **Time.** Each limit, backoff delay and activity delay uses the `Clock` of `SupervisorOptions`, so that a test moves the time with no sleep on a multi-thread runtime.
- **Logs.** No message body, tool input or turn input above debug level, and no marker, member token or driver error text at any level (a CLI error text can hold the bus URL): a driver error is logged with `machine::driver_error_name`, an ID that a driver or a model chose with `machine::SafeId`. The `turns` row and the debug log hold `turn_input::redact_marker_with(&text, &marker)`: a Full auto agent can read the database file.

The state machine is a pure function in `supervisor/machine.rs`. The actor (`supervisor/actor.rs`) does the effects:

```rust
pub fn step(machine: &mut Machine, input: Input) -> Vec<Effect>;

/// `step` reads no clock: each new `InputId` comes from this source. The actor
/// gives `Box::new(InputId::new_v7)`, a test gives a counter.
pub type InputIdSource = Box<dyn FnMut() -> InputId + Send>;
pub struct Machine { /* state, open session, input IDs; issue #60 adds fields */ }
impl Machine {
    pub fn new(open_session: Option<SessionId>, next_input_id: InputIdSource) -> Self;  // `starting`
    pub fn state(&self) -> MemberState;
    pub fn open_session(&self) -> Option<&SessionId>;
    pub fn status(&self) -> MemberStatus;     // the current status; a new route goes out with the next `SetStatus`
}

/// An input holds no channel. For `MemberCommand::Shutdown { reply }` the actor
/// keeps `reply`, gives `Input::Shutdown`, does the effects (the last one is
/// `ShutdownDriver`), and then answers.
pub enum Input {
    Begin,                                    // the actor starts: row "(new) | actor starts"
    Wake, Retry, Shutdown,                    // the commands of the inbox
    ProviderFailed(ProviderError),            // `ProviderService::ready` failed (section 7)
    Driver(DriverEvent),
    Started(DriverResult<SessionId>),         // result of start
    Resumed(DriverResult<()>),                // result of resume
    Prompted(InputId, DriverResult<TurnId>),  // result of prompt
    Claimed(InputId, Option<TurnBatch>),      // answer of the hub
    EffectFailed(Effect),                     // a hub or store effect failed ("Effect results" below)
}
pub enum Effect {
    Start, Resume(SessionId), PromptFirstTurn(InputId), Claim(InputId),
    Prompt(InputId, TurnBatch, TurnNote), FinishInputs { inputs: Vec<InputId>, turn: Option<TurnId>, outcome: InputOutcome },
    SetStatus(MemberStatus), OpenSession { vendor: SessionId, route: Route },
    BeginTurn { turn: TurnId, input: Option<InputId> },   // None: a turn that the CLI started (#195)
    EndTurn { turn: TurnId, stop: StopReason },
    MarkCliTurn(TurnId),   // the turn began for a prompt, but the CLI started it (#195)
    Transcript(TranscriptItem),
    MemberWarning(String), // a recoverable `Error` while the input waits for its turn (#201)
    DropDriver,
    EndSession { vendor: SessionId, keep_note: bool },  // end the open row of `vendor` (UnknownSession,
                                              // section 7); M3: `keep_note`, Start fresh (design-m3 6.4, #306)
    ShutdownDriver,                           // `shutdown` with its limit, then the actor answers
    Log(String),
}
/// A driver event and the turn that it belongs to, for the transcript.
pub struct TranscriptItem { pub turn: TurnId, pub event: DriverEvent }

pub enum SupervisorError { Stopped, UnknownMember(MemberId) }
```

The M1 transitions. Each change of the state or the error gives `SetStatus` with the new status, except the start (`starting` is already stored) and `Shutdown` (the app quits, and the next startup sets `starting`). A new route from `SessionReady` goes out with the next `SetStatus`.

| State | Input | Next state | Effects |
| --- | --- | --- | --- |
| (new), no open session row | `Begin` | `starting` | `Start` |
| (new), open session row | `Begin` | `starting` | `Resume` |
| `starting` | `SessionReady` and `Started(Ok)`, in either order | `starting` | `PromptFirstTurn` |
| `starting` | first `TurnStarted` | `starting` | `OpenSession`, `BeginTurn` |
| `starting` | `TurnCompleted` of the first turn (any stop reason) | `idle` | `EndTurn`, `SetStatus`, `Claim` |
| `starting` | `SessionReady` and `Resumed(Ok)`, in either order | `idle` | `SetStatus`, `Claim` |
| `idle` | `Wake` | `idle` | `Claim` |
| `idle` | `Claimed(Some(batch))` | `running` | `SetStatus`, `Prompt`, then `BeginTurn` on `TurnStarted` |
| `idle` | `Claimed(None)` | `idle` | none |
| `idle` | `EffectFailed(Claim)` | `idle` | `Claim` |
| `running` | `TurnCompleted { Completed or Interrupted }` that lists the input | `idle` | `EndTurn`, `FinishInputs(Done)`, `SetStatus`, `Claim` |
| `running` | `TurnCompleted { Failed }` that lists the input | `idle` | `EndTurn`, `FinishInputs(Retry, count)`, `SetStatus`, `Claim` |
| `running` | `TurnCompleted` of the turn of the input (its ID from `TurnStarted` or from `Prompted(Ok)`) that does not list the input, not a first turn (issue #201) | `idle` | `EndTurn` (when it began), `FinishInputs(Retry, count)`, `SetStatus`, `Claim`. No progress. Each driver lists the input of each turn of a prompt (section 2.2), so this is a fault of the driver: the message can come two times, but it is never lost |
| `running` | `Wake` | `running` | none. The deliveries wait. |
| `idle` | `TurnStarted` with no turn open (a turn that the CLI started by itself, issue #195) | `running` | `SetStatus`, `BeginTurn` with no input (trigger `cli`). An open claim stays open; its batch returns with no attempt (the row of `Claimed(Some)` that cannot run) |
| `running`, a turn of the CLI | its `TurnCompleted` (any stop reason) | `idle` | `EndTurn`, `SetStatus`, `Claim`. No `FinishInputs`, and no progress (see "Automatic restarts") |
| `running`, `prompt` pending (not a first turn) | `TurnCompleted` of the turn that began during the call, with no input listed (issue #195) | `running` | `MarkCliTurn`, `EndTurn`. That turn was a turn of the CLI: no `FinishInputs`, and no progress. The input waits for the result and for its own `TurnStarted` |
| `running` | `Prompted(Err(TurnRunning))` while the turn that began during the call runs, not a first turn (issue #195) | `running` | `MarkCliTurn`, `FinishInputs(Retry, no count)` with no turn. The turn of that `TurnStarted` is a turn of the CLI: the driver stays, and the member waits for its end. An `Exited` during the call then gives the row of `Exited` |
| `running` | `Prompted(Err(TurnRunning))` after a turn of the CLI ended during the call (the row above with a `TurnCompleted`), not a first turn | `idle` | `FinishInputs(Retry, no count)`, `SetStatus`, `Claim`. No restart. An `Exited` during the call gives the row of `Exited` with no attempt counted |
| `running` | `Prompted(Ok(t))`, while the turn that began during the call (not `t`) runs | `running` | `MarkCliTurn` of that turn: it is a turn of the CLI. The turn of the input begins at `TurnStarted(t)`. The member is `idle` only when both turns ended |
| `running`, after `Prompted(Ok(t))`, the turn `t` did not begin, not a first turn | `TurnStarted` with another ID (issue #201, P2-2 of the review round 2 of PR #199) | `running` | `BeginTurn` with no input (trigger `cli`): a turn of the CLI. The input waits for `TurnStarted(t)`, or for a `TurnCompleted` that lists it. A second such `TurnStarted` while a turn of the CLI runs is a stray |
| `running`, a turn of the CLI, the turn of the input did not begin, not a first turn | the `TurnCompleted` of the turn of the CLI lists the input (issue #201: the CLI took the written input into its own turn) | `idle` | `EndTurn`, then `FinishInputs` of the input with that turn: `Done`, or `Retry, count` at `Failed`. `SetStatus`, `Claim`. Progress as for the turn of the input. The turn row keeps the trigger `cli` |
| `running` | `Prompted(Err(TurnRunning))` with no `TurnStarted` and no `Exited` during the call, with a restart left (issue #161) | `starting` | `FinishInputs(Retry, no count)`, `SetStatus`, `DropDriver`, `Resume` (or `Start` with no session row). It uses one automatic restart (see "Automatic restarts") |
| `starting` | `Prompted(Err(TurnRunning))` of the first turn, with a restart left and no automatic restart running (issue #161) | `starting` | `DropDriver`, `Resume` or `Start`. It uses one automatic restart |
| `starting` | `Prompted(Err(TurnRunning))` while an automatic restart runs, or after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts with no progress (issue #161) | `error` (`Other`: no process stopped) | For an open turn: `FinishInputs(Retry, no count)` (`EndTurn(Failed)` first for a begun turn). Then `SetStatus`, `DropDriver`. The text is "The agent stayed busy with an earlier turn ...". The same row applies in `running` |
| `idle` (the turn ended before the call returned) | `Prompted(Err(_))` (the PR #163 review: the reader sends `TurnCompleted { Failed }`, then `Exited`, and the result of `prompt` comes between them) | as for the error in a turn | `Exited` (or an `Exited` during the call): the row of `Exited`; `TurnRunning`: its rows; `LoginNeeded`: `error` (`LoginNeeded`). No `FinishInputs`: the turn finished its inputs. No call goes to a driver that exited (design 2.2, "Calls after `Exited`"). Another error only logs: the turn has its result, and after a `Timeout` the actor poisons the driver, so its `Exited` restarts it |
| any | `Exited`, with a restart left | `starting` | For an open turn: `EndTurn(Failed)` and `FinishInputs(Retry, count)` when it began, else `FinishInputs(Retry, no count)` (see "Automatic restarts"). For a turn of the CLI: `EndTurn(Failed)` only. Then `SetStatus`, `DropDriver`, `Resume` (or `Start` with no session row) |
| any | `Exited` or a failed `Resume` or `Start` while an automatic restart runs, or `Exited` after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts with no progress (see "Automatic restarts") | `error` (`ProcessExited`) | For an open turn: `EndTurn(Failed)` and `FinishInputs(Retry, count)` when it began, else `FinishInputs(Retry, no count)`. Then `SetStatus`, `DropDriver` |
| any | `Error { LoginNeeded }` or `DriverError::LoginNeeded` | `error` (`LoginNeeded`) | `EndTurn(Failed)`, `FinishInputs(Retry, no count)`, `SetStatus`, `DropDriver` |
| `error` | `Retry` | `starting` | `SetStatus`, `Resume` or `Start` |
| any | `Shutdown` | `stopped` | `EndTurn(Interrupted)`, `FinishInputs(Retry, no count)`, `ShutdownDriver` |
| `stopped` | `Shutdown` | `stopped` | `ShutdownDriver` |

`EndTurn` and `FinishInputs` occur only when a turn is open: `EndTurn` when `TurnStarted` arrived for it, `FinishInputs` when its input carries deliveries (not the first turn, and not a turn of the CLI). Each row that ends the open turn (`Exited`, a login error, `Shutdown`, `error`) also ends a turn of the CLI with `EndTurn` (`Interrupted` at `Shutdown`, else `Failed`) and no `FinishInputs`. Section 7 gives the other failures; each one that leaves a driver gives `DropDriver`.

**Effect results.** For each effect, the actor gives back one input on success and one on failure. The machine handles each failure, so that no member waits for ever and no delivery stays `in_turn`:

| Effect | Success | Failure | What the machine does on the failure |
| --- | --- | --- | --- |
| `Start`, `Resume` | `Started(Ok)`, `Resumed(Ok)` | `ProviderFailed` (no driver was made), or `Started(Err)` / `Resumed(Err)`: a failed `create`, a time limit (`Timeout`), a driver error | Section 7 |
| `PromptFirstTurn`, `Prompt` | `Prompted(id, Ok)` | `Prompted(id, Err)`: a time limit, a driver error, or a turn input that cannot be built (no random source for the marker) | Section 7 |
| `Claim` | `Claimed(id, answer)` | `EffectFailed(Claim(id))` | A failed claim changed nothing. Claim again in `idle`. |
| `FinishInputs` | nothing | `EffectFailed(FinishInputs { .. })` | Send the same `FinishInputs` again. A finish is idempotent. |
| `SetStatus` | nothing | `EffectFailed(SetStatus(..))` | Send the current status again. |
| `OpenSession` | nothing. When the open row of the member already has this vendor session, it also succeeds (no second row): `SupervisorStore::open_session` returns `Conflict` for any open row; the actor then reads `open_session_of(member)`, and when its `vendor` is this session, it uses that row ID. One actor writes the rows of a member, so the two calls need no transaction. The new row keeps the origin of the session (`started` in M1; `restarted` is the restart with handoff of M2). | `EffectFailed(OpenSession { .. })` | Send it again while it is the open session of the machine. |
| `EndSession` | nothing. With no open row of its `vendor` it also succeeds. | `EffectFailed(EndSession)` | Send it again. The effect names its row, so a late `EndSession` never ends the row of a newer session, and no `OpenSession` follows it (issue #306; it replaces the reopen rule of issue #127. The liveness property checks that the row of the store equals the open session of the machine at rest). |
| `BeginTurn`, `EndTurn`, `Transcript` | nothing | `EffectFailed(..)` | `Log` only. No state and no delivery depends on these records. The startup closes a turn row that stays `running`. |
| `DropDriver`, `ShutdownDriver`, `Log` | nothing | none: the actor drops the driver in each case | |

The actor gives `EffectFailed` only after a backoff delay: 1 s, doubled after each failure in a row of that effect, at most 30 s, and reset after a success. It handles other inputs while it waits. A failed write changed nothing (one transaction). The machine sends the effect again at once, so the delay of the actor is the only delay. After `Shutdown` the machine ignores each input, also a failed `FinishInputs` of the shutdown and a finish that waits in the backoff of the actor: the next startup recovers what a stopped actor left (`recover` resets each `in_turn` delivery). Thus `Shutdown` means "the app quits" and nothing else. A later stop of one member while the app runs (M2: remove a member, close a room) must not use `Shutdown` as it is: it needs a state that keeps sending its finishes.

Rules of `step` (issue #60):

- **One driver call at a time.** A call is pending from its effect (`Start`, `Resume`, `PromptFirstTurn`, `Prompt`) until its result input (`Started`, `Resumed`, `Prompted`, `ProviderFailed`). No driver effect occurs while a call is pending, except `ShutdownDriver`: the actor drops the pending call first (section 2.2).
- **A new driver for each start.** `Start` and `Resume` make a new driver. When a driver exists, `DropDriver` comes first. `SetStatus` comes before `DropDriver`, because the shutdown of a driver can take its full limit. `DropDriver` with no driver (a failed `create`) does nothing. `ProviderFailed` means that the actor made no driver.
- **Events and results in any order.** The actor drains events while a call is pending, so `SessionReady` can arrive before or after `Started` or `Resumed`, and `TurnStarted`, `TurnCompleted` or `Exited` can arrive before `Prompted`. The machine waits for both parts. An `Exited` that arrives while a call is pending takes effect at the result of that call. A `TurnCompleted` before `Prompted` makes the member `idle`, and the `Claim` waits for `Prompted`. A `TurnCompleted` that arrives before `Prompted` and before `TurnStarted` waits for `Prompted`: with the same turn ID it ends the turn, with another ID it is a stray.
- **Automatic restarts (PRD 8.6).** Each unexpected exit gets one automatic restart. The restart runs from its `Start` or `Resume` until the member is `idle`. When its call fails, or the process exits again before `idle`, the member goes to `error` (`ProcessExited`). After `MAX_RESTARTS_WITHOUT_PROGRESS` (3; `MAX_RESTARTS_WITHOUT_TURN` is the old name of the same constant) restarts with no progress, the next exit also gives `error`, with the text "after N automatic restarts the agent finished no message". **Progress** is only a turn with deliveries (from `Prompt`) that ends `Completed` or `Interrupted` (a turn that the CLI started by itself is not progress) (a test pins each of the two); `Begin` and `Retry` also reset the count. A first turn is not progress, also when it completes, and a turn that ends `Failed` is not progress. (Issue #111: with a reset at each completed first turn, the loop first turn, `Exited`, `Resumed(Err(UnknownSession))`, `Start` ran for ever, one model turn on the subscription of the user in each round.) Two exits of an idle member (one shared Codex process) thus give two restarts, not `error`; a fourth with no progress between gives `error`. Each exit in a turn that began (`TurnStarted`) also counts one attempt of its deliveries, so the store sets them `failed` at the third. An exit before the turn began counts no attempt: the driver accepted the prompt (or refused it with `DriverError::Exited`) just before its process exited, for example after a failed check, and the agent never got the input (issue #150). Such an exit still uses one automatic restart. `TurnRunning` from `prompt` follows the same rule (issue #161): the driver refused the input because it sees a turn that the supervisor did not start (design 2.2), so no attempt counts. The driver and the machine then do not agree on the turn, so the machine drops the driver and restarts it, as at an exit. A `TurnStarted` during the call is different (issue #195): a driver sends no `TurnStarted` for an input that it refuses, so that turn is a turn that the CLI started by itself. No attempt counts, the driver stays, and no restart is used (the rule "A turn that the CLI starts by itself" below). The drop ends the late state only when that state is in the dropped driver. A late state that outlives the driver (for example a guard of a thread in a shared Codex process) is the duty of the driver: it waits for the late turn before it returns `TurnRunning` (design 2.2). The machine adds no delay. Each `TurnRunning` uses one automatic restart, also in a first turn. `TurnRunning` while an automatic restart runs, or after the bound, gives `error` with the kind `Other`, not `ProcessExited`: no process stopped. The text tells the user that the agent stayed busy with an earlier turn, and the hint of `Other` tells the user to click Retry. **Bound:** with no input of the user, each loop of driver calls ends: restarts by this count (also a driver that always exits before its turn begins, or always returns `TurnRunning` from `prompt`: it ends in `error` after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts, with no attempt counted), failed delivery turns by the attempts of each delivery, first turns because each one needs a restart. A property test (`termination`) runs any driver behaviour against a hub that counts attempts, and checks that the run ends in `error` or at rest with a bounded number of `Start`, `Resume`, `PromptFirstTurn` and `Prompt` effects.
- **A definite error wins.** `LoginNeeded`, `StartCheck`, `Unsupported` and `InvalidConfig` from `start` or `resume` give their own kind (section 7), also when an `Exited` arrived during the call or the start was an automatic restart. An `UnknownSession` from `resume` ends the session row, then `Start` follows (an automatic restart stays automatic).
- **The first turn.** A first turn that ends `Failed` still makes the session durable, so the member goes to `idle` (not `error`, as PRD 8.1 says for a failed start): the deliveries can flow, and a later exit resumes. A first turn that completes with no `TurnStarted` opens the session at its `TurnCompleted`, so that the next turn has a session row.
- **Each claimed input is finished one time.** A `Claimed(Some)` that cannot run (the member left `idle` while the claim was open, or the input is not the open claim) gives `FinishInputs(Retry, no count)` at once. A `Wake` while a claim is open gives a new `Claim` after an empty answer. An open claim stays open over a restart. `Shutdown` adds the open claim to its `FinishInputs`: the hub handles the claim first, because one channel keeps the order. A login error ends the open turn, so a later `TurnCompleted { Failed }` of that turn counts no attempt.
- **A turn that the CLI starts by itself (issue #195).** A `TurnStarted` in `idle` with no turn open starts a turn of the CLI: the member is `running` until its `TurnCompleted`, so no `Claim` and no `Prompt` occur (PRD 7.4, one turn at a time), and a delivery waits. Its events go to its transcript. It has no input: it finishes no delivery, counts no attempt, and is no progress. **A `TurnStarted` while the `prompt` call is pending is a guess.** The machine gives `BeginTurn` with the input, because the turn is normally the turn of that input. Three facts can show that it was a turn of the CLI (review round 1 of PR #199, P1-1): its `TurnCompleted` does not list the input while the call is still pending; `prompt` returns `TurnRunning` (the driver sends no `TurnStarted` for a refused input, section 2.2); or `prompt` returns `Ok` with another turn ID. Then the machine gives `MarkCliTurn` (the row gets the trigger `cli` and no input text), and the input does not finish with that turn: it returns with no attempt (`TurnRunning`), or it waits for its own turn (`Ok`). **After `Ok(t)`, a `TurnStarted` with an ID that is not `t` is a turn of the CLI** (issue #201): the machine gives `BeginTurn` with no input, and the input waits. **Only a `TurnCompleted` that lists the input finishes it as done** (issue #201; each driver lists the input of each turn of a prompt, section 2.2): `Done` at `Completed` or `Interrupted`, a counted retry at `Failed`. This is also true for the `TurnCompleted` of a turn of the CLI that lists the input: the CLI took the input into that turn. The end of the turn of the input that does not list the input is a fault of the driver: the input returns with a counted attempt, and the turn is no progress. The machine does not limit the length of such a turn: a turn that never ends keeps the member `running`, as a prompted turn does (PRD 8.6 warns of a silent turn). **A known limit: an exit during a turn of the CLI that began during the call** (P3-1 of the review round 2 of PR #199). In the order `Claimed`, `TurnStarted(c1)`, `Prompted(Err(Exited))`, the machine takes `c1` as the turn of the input (the guess above), so the exit counts one attempt of the input, and the turn row of `c1` keeps the trigger `delivery`. The machine cannot tell this order from a broken stdin after the `TurnStarted` of the input (Codex, #153). The effect is one extra attempt, never a loss. With the Claude driver the order needs a turn of the CLI in the moment of the prompt and an exit before the call returns.
- **A stray input is ignored with `Log`:** a result with no matching call, a `TurnStarted` outside `idle` with no prompt that waits, a second `TurnStarted` while a turn runs, a `TurnCompleted` of a turn ID that the machine does not know, any event in `error`, any input in `stopped` but `Shutdown`, an `EffectFailed` of a driver effect.
- **A lost output (issue #170).** `Error { kind: OutputLost }` of an open turn that is not a first turn marks that turn. When the marked turn ends `Failed` (its `TurnCompleted`, or an `Exited` that aborts it), the machine keeps the `seq` of each message of its batch. Each later `Prompt` whose batch holds one of them has `TurnNote::OutputLost`, else `TurnNote::Plain`. A turn that ends `Completed` or `Interrupted` removes its messages from the kept list. A newer lost turn replaces the list. **The note goes only in the same session**: the note tells the agent that its earlier work is in its session, so each `Start` (a new session, for example after `resume` returned `UnknownSession`) clears the list. The list is in memory only: after a restart of the core the messages come again with no note. The attempts and the restart follow the rows of `TurnCompleted { Failed }` and `Exited` with no change: one attempt counts, and one automatic restart resumes the session.
- **Transcript.** `TextDelta`, `ToolCall`, `ToolResult`, `Usage` and `Error` of the open turn give `Transcript`. **A warning with no turn** (issue #201, review round 1 of PR #203, P2-1): while the input of a prompt waits for its `TurnStarted` and no turn runs (for example a written prompt of the Claude driver that the CLI did not start), a recoverable `Error` (the silence warning of PRD 8.6) gives `MemberWarning` with its text. The actor shows it as activity with no turn ID (`UiEvent::Activity`, `turn_id: None`, kind `Error`), which the UI shows as the activity line of the member. It writes no row: no turn exists. Each other event with no turn only logs. `MemberWarning` has no result input, and `Debug` shows only the length of its text. A `ToolResult` goes to the turn of its `ToolCall`, also after `TurnCompleted` or in the next turn (PRD 6.1). The machine keeps the open tool calls of the open turn and of the last turn, at most `MAX_OPEN_TOOL_CALLS` (256). A late `Usage` goes to the turn that ended last. `Compacted`, `PermissionRequest` and `PermissionClosed` give only `Log` in M1.
- **`Log` texts hold no message body and no tool input.** They name events and IDs.

One turn at a time: `Claim` and `Prompt` occur only in `idle`, and the member leaves `idle` before `prompt` is called, and also at a turn that the CLI started by itself. `needs_approval`, `compacting` and `held` are not reached in M1. A unit test covers each row. Property tests cover the rules above with random inputs, out-of-order events and effect failures, and check liveness: from each reached state, a driver and a hub that work bring the member back to `idle`.

**The turn input** (PRD 7.4). The actor builds it with `render_turn_input_with(batch, &TurnMarker::random()?, note)` for each `Prompt`. A failure of the random source is `Prompted(id, Err(..))`. The actor writes `redact_marker_with(&text, &marker)` to `turns.input` and to each log, never the text itself. That removes the copies of the marker that the app keeps. It does not remove each copy: both CLIs keep each prompt in their own session files (the Claude transcript file, the Codex rollout file, PRD 6.1), and an agent on Full auto runs as the same user and can read them. Thus the defence against an old marker does not rely on its secrecy. It relies on (1) the timing: the marker of an input is drawn after each body of its batch exists, so no body can hold it, and (2) the card (PRD 8.3): only the marker of the first line of the current input is valid, and a marker of an earlier input is invalid. A strict parser refuses an old marker; a model follows the card. **Residual risk:** an agent can read an old marker of another agent in the session files of a CLI, and then only the model's compliance with the card stops a header with that marker. An agent's permission preset is never changed by a message (PRD 12), so a forged header can make an agent do only what it can already do.

```rust
pub struct TurnMarker(String);   // 16 random bytes as hex; Debug prints no value
impl TurnMarker {
    pub fn random() -> Result<Self, getrandom::Error>;
    pub fn from_bytes(bytes: [u8; MARKER_BYTES]) -> Self;   // tests
    pub fn as_str(&self) -> &str;
}
pub fn render_turn_input(batch: &TurnBatch, marker: &TurnMarker) -> String;   // TurnNote::Plain
/// `OutputLost` adds the line `OUTPUT_LOST_NOTE` (PRD 7.4) after the first line and the roster line.
pub enum TurnNote { Plain, OutputLost }
pub fn render_turn_input_with(batch: &TurnBatch, marker: &TurnMarker, note: TurnNote) -> String;
/// The redacted copy: each occurrence of `marker` (also each copy in a grown marker and in a
/// body) is replaced by a placeholder that the input does not hold: `REDACTED_MARKER`
/// ("MARKER"), else "MARKER-1X", "MARKER-2X", ... Each placeholder starts and ends with a
/// character that is not hex, so the copy holds no occurrence of the marker. Replacing the
/// placeholder back gives the input exactly. The copy is for a person to read.
pub fn redact_marker_with(turn_input: &str, marker: &TurnMarker) -> String;
/// The same when the marker is not at hand: it reads the marker from the first `[marker <hex>]`
/// of the text. A text with no marker line (the first turn text) comes back unchanged.
pub fn redact_marker(turn_input: &str) -> String;
```

- A message is between `<<<MARKER #seq from "name" ...>>>` and `<<<MARKER end #seq>>>`. The body is copied with no change. When a text of the batch holds the marker, the renderer makes the marker longer until no text holds it, so each occurrence of the marker is a frame line. The sender of a body cannot know the marker of a later turn input, so it cannot make a header that the agent takes as real. The safety does not depend on a list of hostile forms: invisible and look-alike characters change nothing.
- The room name, the recipient name, each sender name, each roster name and each role are quoted strings. PRD 7.4 lists the exact set of characters that are escaped as `\u{hex}`; `"` and `\` are `\"` and `\\`.
- **No secret in a log** (issue #127). A text from a driver, a provider, the hub or a user can hold a secret: a CLI error about the bus server can hold the bus URL with the member token (`docs/drivers.md`, "Never log"; PRD 12). So:
  - `Debug` of `Effect`, `Input`, `TranscriptItem` and `Machine` prints no message body, no text of the agent, no tool input or summary, no error text and no user text. A batch shows its `seq` values; an event its kind and IDs (`RedactedEvent`); a `DriverError` its variant and the values that are not text, such as `StartCheck { check: BusConnection, .. }` or `Protocol(..)` (`RedactedDriverError`); a `ProviderError` its variant (`RedactedProviderError`); a `MemberStatus` its state, error kind and route (`RedactedStatus`).
  - Each ID and tool name from a driver or the hub goes through `SafeId`. It shows the text only when the text has at most 128 bytes (`SAFE_ID_MAX_BYTES`) of ASCII letters, digits, `_`, `.` and `-`, **and** holds no run of 32 or more hex digits in either case (`SECRET_HEX_RUN`); else it shows `<hidden N bytes>`. A URL cannot pass the first rule. A bare member token (32 random bytes as 64 hex characters, design 5.1 and `bus_mcp/tokens.rs`), a turn marker and a child marker (32 hex characters each) cannot pass the second, at any place in the text. A token hash is raw bytes (`[u8; 32]`) and is never made into text. The rule hides the accidental forms of a secret only: a token split into short runs by `.`, `-` or `_` shows in full. That has no security impact, because only an agent that knows the token can make such a text, and that agent can already use the token. A UUID has hex runs of at most 12, and tool names and tool call IDs have no long run, so no normal ID is hidden. A rule on base64 characters was not chosen: it hides long tool names such as `mcp__server__a_long_tool_name`. The model chooses `ToolCall.name` and `PermissionRequest.tool`, and an agent can read its MCP configuration with its token, so this rule matters.
  - The `Log` texts of the machine hold only event and effect names, error variants and `SafeId` values.
  - `MemberError.message` keeps the text of the error, because the user must see it (the driver removes each token first, PRD 12), for example "the agent process exited, and the automatic restart failed: protocol error: …". It goes to the hub and the UI, never to a log: log a status with `RedactedStatus`.
  - Other types whose derived `Debug` or `Display` prints such text, and that the actor holds: `DriverEvent` (use `RedactedEvent`), `DriverError` and `ProcessError` inside it (`RedactedDriverError`), `ProviderError` (`RedactedProviderError`), `MemberStatus` and `MemberError` (`RedactedStatus`), `HubCommand::SetMemberStatus` and `HubCommand::Post`, `drivers::TurnInput` (the live marker and each body: log only `redact_marker_with`), `TurnBatch`, `TurnItem`, `RosterEntry`, `store::NewTurn`, `TurnRow` and `TurnEventRow`, `LaunchConfig.instructions`, and the `Display` of `ProcessError`. Later: `SessionSummary.first_prompt` (M2), `Decision::Deny { reason }` (M3). `BusUrl` and `DriverContext` are safe.
  - The actor can use the same helpers for its own logs. A test puts `http://127.0.0.1:1/mcp/SECRET` in each text and error field, runs the machine in each state that makes a `Log` text, and checks `format!("{:?}")` and the lines of `logging::capture`. Still log effects and inputs only at debug level.
- The kind is in the header only when it is not `message`. The human has the label `(the human)`, an external member `(external member)`. The roster line is `[members] "impl" ("implementer"), "human" (the human).`
- A strict reference parser in the tests reads the format back. It is written from the text of PRD 7.4 alone and shares no code with the renderer (its own escape set, labels and footer). Property tests check that for any texts (any Unicode, the characters at each edge of the escape set, a copy of a whole earlier turn input with its marker, the marker of this input in a body, a name, a role or the room), the parse gives back exactly the batch, and that the redacted copy holds no marker.
- **Size limit.** One claim takes the pending deliveries of the member in `seq` order until their bodies hold `model::MAX_TURN_INPUT_BYTES` (64 KiB), and always at least one. The rest stays `pending`. The store enforces it in `HubWriter::claim_deliveries` (#103). The machine needs no change: it claims again after each turn, with no wake. A test runs a limited claim through the real hub actor and the machine.

The first turn text is `templates/first_turn.txt`. The instruction text is the card, then `Room brief:` and the brief, then `Your instructions:` and the prompt of the agent. An empty brief or prompt is left out. The card (PRD 8.3) tells the agent how to read the turn input. `{roster with roles}` lists the other agents as `"name" (role)`, or `none`. The human, the member itself and removed members are not in it. An empty role is `member`. Each value is one line: control characters, line breaks and invisible format characters show as `\u{hex}`. `{cwd}` is the working directory of the member, else the repository of the room. One pass fills the placeholders, so a value cannot add a placeholder.

### 4.3 Driver events to the store and the UI

For each `DriverEvent`, in the order of arrival, the member actor:

1. Runs `step` and does the effects.
2. Writes the transcript. It joins text deltas into one `text` event and writes it when a different event arrives or the turn ends. A turn that the CLI started by itself gets its `turns` row with the trigger `cli` and an empty `input` (issue #195), and its events and activity as each turn. `ToolCall`, `ToolResult` and `Error` are one `turn_events` row each. `Usage` goes to the `turns` row at `EndTurn`. The payloads are JSON objects: `{"text"}`, `{"id", "name", "input"}`, `{"id", "ok", "summary"}` and `{"message", "kind", "recoverable"}`. A late `ToolResult` gets the next row of the turn of its `ToolCall`. A `Usage` after `EndTurn` is not stored: the store keeps the first end of a turn, and it has no other write of the usage.
3. Emits `UiEvent::Activity`. It joins text deltas for at most 50 ms before an emit.

The store write is awaited, so a slow disk slows the driver reader (section 2.2). `EventSink::emit` never waits: a slow webview changes nothing in the core. The UI reads state again with a command when it sees a gap in `seq` or gets `core://resync` (section 8.2).

Order: the hub emits `MessageAppended` in `seq` order, after the commit, from one task. The actor of one member emits the activity of that member in order. No order exists between two members, and none is necessary.

### 4.4 Sequences

**A human message for an agent.** The room has the agents `impl` and `reviewer`.

1. The UI calls `post_message` with `to: ["impl"]`. The command sends `HubCommand::Post { origin: Human }`.
2. The hub checks, routes (rule 3), and commits message #1 with one `pending` delivery for `impl`.
3. The hub emits `MessageAppended`, calls `link.wake(impl)`, and answers `{seq: 1}`.
4. The actor of `impl` is `idle`. It makes an `InputId` and sends `ClaimDeliveries`.
5. The hub sets the delivery to `in_turn` with that input and answers with the `TurnBatch`.
6. The actor sets the status `running`, builds the turn input and calls `driver.prompt`.
7. The driver writes the input to the CLI. `TurnStarted` arrives. The actor writes the `turns` row.
8. The agent calls the bus tool `send` with `to: ["reviewer"]`. The CLI makes an HTTP request to the bus URL of `impl`.
9. The bus resolves the token to the member `impl` and sends `HubCommand::Post { origin: Member(impl) }`.
10. The hub computes depth 1, commits message #2 with a `pending` delivery for `reviewer`, emits, wakes `reviewer`, and answers. The bus returns `{"seq": 2, "delivered_to": ["reviewer"], "to_human": false}` to the agent.
11. The actor of `reviewer` claims and starts its turn. Steps 4 to 7 run for `reviewer`, at the same time as the rest of the turn of `impl`.
12. `TurnCompleted { inputs: [input] }` arrives for `impl`. The actor sends `FinishInputs(Done)`. The hub sets the delivery of message #1 to `done`.
13. The actor sets the status `idle` and claims again. The answer is `None`.

**Startup and recovery.** `Core::start_with(CoreConfig)` in `state.rs` does these steps in order. `CoreConfig::new(name, version, data_dir, factories, events, providers)` takes the data directory (an absolute path), the driver factories, the event sink and the `ProviderOptions`, so that a test gives fake providers; `with_watchdog(app_executable)` selects the watchdog and the exit hooks (`ProcessMode::Watchdog`; a test keeps `ProcessMode::NoWatchdog`), and `with_supervisor` gives the `SupervisorOptions`. `state::start` builds the configuration of the app: the data directory of `data_dir.rs`, the two factories (`state.rs` is the only file outside `drivers/` that names them), a `TauriSink`, and the watchdog with `current_exe()`. `state::start_in` (the IPC tests) gives no factory and no watchdog. `state::launch` starts the core of a configuration, sets the status of `CoreState`, and sends `core://ready`. `Core::from_parts(CoreParts)` builds a core from handles, for tests of the commands: `CoreParts::new(name, version, store, hub, supervisors, providers, events)`, then `with_bus`, `with_processes` and `with_task` (the struct is `non_exhaustive`, so a later part needs a default and breaks no test). `CoreState::set_ready(core)` makes the core of a test the core of the Tauri commands. `Core::abort().await` is the test equivalent of a kill. It aborts each task of `CoreParts::tasks` (#74 gives the hub task and the supervisor manager task with `with_task`) and waits until each one has stopped. Then it drops the token of the core itself, waits until each other `CoreToken` of the core is dropped, and calls `BusServer::stop`. `CoreParts::token()` gives a token before the core is built. `Core::token()` gives one while the core runs (the core holds its own token until `abort`), and `Core::weak_token()` gives a `WeakCoreToken`: a core from `Core::start_with` thus also gives tokens, for example to `FakeControl::hold_core_token(core.weak_token())`. Each task of the core that is not in `CoreParts::tasks` holds one: each member actor (section 4.2), and through the actor each task of its driver (section 2.2). A token sends nothing: only its drop counts. A `WeakCoreToken` does not keep the core alive and gives a token (`upgrade`) while the core runs. Thus, when `abort` returns, no task of that core that holds a token runs, and a URL of its bus gets no answer: no connection, as after a real kill. Each call of `abort` keeps this: two calls at the same time (the second waits for the first), a call after a call that was cancelled by a time limit (the work stays in the core, and the next call continues it), and a call after the work is done (it returns at once). A token that no aborted task owns makes `abort` wait without end: a leak, which a test with a time limit shows. Do not call `abort` from a task of the core: it aborts its own task and does not complete. `abort` does not stop child processes (after a real kill the watchdog and the sweep stop them, section 4.5), blocking work that a task started (`spawn_blocking`), or a database statement that sqlx already gave to its SQLite thread: these continue to their end, so a commit can land after `abort` returned. Move a `CoreToken` into a `spawn_blocking` closure that `abort` must wait for. The member actors get the token through the field `core_token` of `SupervisorDeps` (`parts.token()`). A step that fails stops the startup (the hub stops and the store closes), and `CoreState` gets the failed status with its reason; steps 4 and 5 only set a status.

0. Take the single-instance lock of the data directory (`instance.rs`, issue #78): an exclusive OS lock (`File::try_lock`, `flock` on Unix) on `<data dir>/aichatrooms.lock`. It ends with the process, also after a crash or `kill -9`, so a stale lock is not possible; the file itself stays. A second core on the same data directory stops here, before the store opens and before the sweep, so it runs no recovery on the live database and does not empty the scratch root of the first copy. The lock makes a missing data directory with mode 0700 (a folder that exists keeps its mode), and opens the lock file with `O_NOFOLLOW`: a symbolic link in its place is refused. In the app, `state::start` first raises the soft limit of open files to 10240 (`platform::raise_open_file_limit`; at most the hard limit; an app that Finder starts gets 256 on macOS), then calls `instance::claim`, which takes the lock and starts the focus server: a second start asks the first copy to bring its window to the front (a loopback port and a random key in `<data dir>/aichatrooms.focus`, mode 0600) and exits. When the first copy does not answer, the second start sets the failed status with a short reason and opens nothing. `state::start` gives the lock and the focus server to the core with `CoreConfig::with_instance_lock` and `CoreConfig::with_focus_server`; `start_with` fails when either one is for another data directory, and with no lock it takes one itself. When it fails before it keeps them, it stops the focus listener of the caller. The guard is for each data directory, not for the machine, so dev runs in two worktrees run at the same time. `Core::shutdown` closes the focus server (the listener stops and the focus file goes) before its step 1, and releases the lock after its step 3 only when each step ended in time: after a step that was given up, a child, a task or the store can still use the directory, so the lock stays until `Core::abort`, a drop of the core or the end of the process. In the app, the process ends directly after the shutdown (issue #167). `Core::abort` stops the focus listener and releases the lock, as a kill does; the focus file stays. The single-instance plugin of Tauri is not used: it is one guard for each app identifier, not for each data directory.
1. Open the store and run the migrations.
2. `ProcessManager::start` with `current_exe()` (a test: `ProcessManager::without_watchdog`), then `sweep`: kill the children that an earlier core left (section 4.5). Then `install_exit_hooks`, after any other code that sets a panic hook (the app only).
3. `HubWriter::recover` and `SupervisorStore::close_open_turns`. No actor runs at this time. Then the scratch root `<data dir>/scratch` is made again, empty, with mode 0700, with the marker file `.aichatrooms-scratch` (`SCRATCH_MARKER`). It holds one directory for each member (`DriverContext.scratch_dir`, private through the mode of the root); the Codex driver runs its shared process in it. It lives as long as the core: only the startup empties it, after the sweep. The data directory can be any folder (`AICHATROOMS_DATA_DIR`), so the startup deletes an old root only when it has the marker: a folder `scratch` with no marker stops the startup with an error that names it (the home directory shown as `~`). A marked root that cannot be deleted is moved aside to `scratch.old-<id>`, marked again, and the startup continues; the log names the new folder. Each later start deletes the marked `scratch.old-*` folders first, best effort: they hold the launch folders of old agents.
4. `ProviderService::start_with` with the `ProviderOptions` that the caller gives: probe the login shell (the app gives `ProviderOptions::login_shell()`, a test gives `Probe::Given`) and build the agent environment. It gets the process manager of step 2 as its spawner: each CLI run of a refresh is a recorded child (issue #141).
5. Its first `refresh`: discovery, flag check and credential state for each factory.
6. `supervisor_channel`, then `spawn_hub` with the link of the supervisor.
7. `BusServer::start` with the `HubHandle`, on a free loopback port. Then `spawn_supervisor` with the bus.
8. The manager starts one actor for each agent member of each room in `running`. An actor with an open session row calls `resume`. An actor with none calls `start`. The manager reads the rooms before it handles its first command, so `start_with` sends one command (a `Retry` of no member) and waits for its answer: when `start_with` returns, each actor runs.
9. Each actor that reaches `idle` claims. The deliveries that step 3 reset go into a new turn.
10. Send `core://ready`.

The process of a killed core is gone, so each agent gets a new process, a new member token and a new bus URL at step 8. On Codex the agent sees the messages of a killed turn two times (PRD 7.4).

**Shutdown.** Tauri calls `Core::shutdown` on `RunEvent::ExitRequested` and `RunEvent::Exit`. It has a limit of 5 s in total (`CORE_SHUTDOWN_LIMIT`; `supervisor::actor::SHUTDOWN_LIMIT` is the 4.5 s of step 1). Steps 1 and 2 must end 0.5 s before the limit, so that step 3 has time, and in step 3 the wait for the tasks ends 0.2 s before the limit, so that the store always gets time to close. A step that does not end in its time is given up, and the next step runs. The close of the store is a task of its own: when it is given up, it goes on until the process ends (issue #488: on a loaded Windows machine the last merge of the WAL file took up to 0.85 s). When the process ends first, no data is lost: the next start reads the WAL file. `Core::shutdown` gives a `ShutdownReport`: `in_time`, and the time to the limit when the close of the store started (at least about `STORE_RESERVE`). A test checks it. A second call returns when the first one is done. An exit signal (`SIGTERM`, `SIGINT`, `SIGHUP`) ends the app the same way: `lib.rs` gives `process::set_exit_request` the call `AppHandle::exit(128 + signal)`, so the exit events run `Core::shutdown` (section 4.5, "The signal handlers"). A quit while the core still starts (the login-shell probe, the wait for the scan) runs no `Core::shutdown`: the watchdog stops the agents, and the next startup recovers a claimed delivery with a counted attempt.

1. The supervisor manager sends `Shutdown` to each actor. An actor returns its `in_turn` deliveries to `pending` with no attempt counted (the open input and the input of an open claim, section 4.1, "Who returns a claimed input"), calls `driver.shutdown`, and answers. It does not wait for a turn to finish. The manager answers after each actor task ended, at most `Limits::shutdown` (4.5 s); an actor that it aborts at that limit keeps its bus token until step 3.
2. `ProcessManager::stop_all` runs the stop procedure for each child that is still alive, with a grace of at most `QUIT_GRACE`.
3. The bus server stops (each token is revoked). The hub handles its queue, then stops, and its task and the manager task end. The store closes, and SQLite merges the WAL file.

A quit in a turn thus loses the reply in progress, and no message.

### 4.5 Process cleanup (`process/`)

Spike #18 gives the mechanism (`docs/drivers.md`, "Process cleanup on macOS (#18)", "Recommendation"). No single part covers each exit path of the core, so the design has three parts: one stop procedure, a watchdog process, and a startup sweep. A kill of the process group alone is not sufficient: each CLI starts a tool command in a new session.

Each agent process starts through one interface. A driver does not call `tokio::process::Command` itself. The short commands of `cli_env` (the probe shell, `--help`, `--version`, the credential check) are not agents: they run with a time limit, and the probe uses `platform::new_session`. `--help`, `--version` (issue #141) and the credential check of each factory (issue #361) are recorded children of `ProcessSpawner`: each has a `child_processes` row, the watchdog and the startup sweep know it, and the stop procedure stops it after its limit. The probe is the one exception (owner decision, #141). All platform-specific code is in `process/platform.rs`: the process facts (`proc_pidinfo` on macOS, `/proc` on Linux), the signals, `setsid`, and the only `unsafe` blocks of the crate.

```rust
// process/mod.rs: what the drivers see
#[async_trait]
pub trait ProcessSpawner: Send + Sync {
    async fn spawn(&self, spec: ChildSpec) -> Result<ManagedChild, ProcessError>;
}
pub struct ChildSpec {
    pub owner: String,                    // a member id, or "provider:<provider id>" (a shared process or a CLI run)
    pub program: PathBuf,                 // full path
    pub args: Vec<OsString>,
    pub env: Arc<AgentEnv>,
    pub extra_env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub graceful: GracefulSignal,         // the driver decides it
}
pub enum GracefulSignal { Term, Int }
pub struct ExitInfo { pub code: Option<i32>, pub signal: Option<i32> }
pub enum ProcessError { Spawn { program: String, source: io::Error }, Io(io::Error), Store(StoreError),
                        NotImplemented(&'static str),   // permanent; the wave 0 watchdog returns it
                        WorkingDirectory { folder: String, problem: DirectoryProblem } }   // #471
pub enum DirectoryProblem { Missing, NotADirectory, NoPermission }
/// #471: the supervisor calls it before each start and resume. `folder` shows the home as `~`.
pub async fn check_working_directory(cwd: &Path) -> Result<(), ProcessError>;
pub const CHILD_MARKER_VAR: &str = "AICHATROOMS_CHILD_MARKER";
pub struct ManagedChild {
    pub stdin: ChildStdin, pub stdout: ChildStdout, pub stderr: ChildStderr,
    pub control: ChildControl,
}
impl ChildControl {
    pub fn pid(&self) -> u32;
    pub async fn wait(&mut self) -> ExitInfo;
    /// The stop procedure with the graceful step. `grace` is the wait of step 2.
    pub async fn stop(&mut self, grace: Duration) -> ExitInfo;
}

pub struct ProcessManager { /* implements ProcessSpawner */ }
impl ProcessManager {
    /// Starts the watchdog, the heartbeat task and the descendant recorder.
    pub async fn start(log: ProcessLog, app_executable: &Path) -> Result<Arc<Self>, ProcessError>;
    /// The same with no watchdog, for tests: a test binary cannot run as the watchdog.
    pub fn without_watchdog(log: ProcessLog) -> Arc<Self>;
    /// Each child that did not end under the control of the manager.
    pub fn live_children(&self) -> Vec<LiveChild>;   // LiveChild { owner, leader, pgid }
    /// Startup, before the first agent starts.
    pub async fn sweep(&self) -> SweepReport;
    /// Normal quit. The stop procedure for each live child, at the same time.
    pub async fn stop_all(&self, grace: Duration);
    /// Installs the panic hook and the handlers for SIGTERM, SIGINT and SIGHUP.
    /// Each one runs `stop_all_blocking` and then lets the process exit.
    pub fn install_exit_hooks(self: &Arc<Self>);
    /// For the panic hook: no async code, no database write.
    pub fn stop_all_blocking(&self, grace: Duration);
    /// The pid of the watchdog that runs now (#68: tests and live tests).
    pub fn watchdog_pid(&self) -> Option<u32>;
}

// process/platform.rs
pub struct ProcessIdentity { pub pid: u32, pub started_at_us: i64 }
pub struct ProcessFacts { pub pid: u32, pub ppid: u32, pub pgid: u32, pub started_at_us: i64 }
pub enum IdentityCheck { Same, Gone, Reused }
pub enum Signal { Term, Int, Kill }
pub fn facts(pid: u32) -> Option<ProcessFacts>;           // a zombie counts as gone
pub fn all_processes() -> Vec<ProcessFacts>;
pub fn check(identity: &ProcessIdentity) -> IdentityCheck; // equality of the start time, no tolerance
pub fn descendants(root: &ProcessIdentity) -> Vec<ProcessIdentity>;
/// Sends the signal only if `check` gives `Same`.
pub fn signal(identity: &ProcessIdentity, signal: Signal) -> bool;
/// Sends the signal to the group only if the leader passes `check` and leads `pgid`.
pub fn signal_group(leader: &ProcessIdentity, pgid: u32, signal: Signal) -> bool;
pub fn new_session(command: &mut tokio::process::Command);  // setsid in the child
pub fn account_shell() -> Option<PathBuf>;                  // getpwuid_r, for cli_env (section 6)
pub fn new_process_group(command: &mut tokio::process::Command); // a new group, no new session
pub fn exit_signal(status: &std::process::ExitStatus) -> Option<i32>;
// Added by #68:
pub fn descendants_in(all: &[ProcessFacts], root: &ProcessIdentity) -> Vec<ProcessIdentity>;
/// The group of a child that the caller holds and did not reap (the handle is the identity).
pub fn signal_unreaped_group(child: &tokio::process::Child, signal: Signal) -> bool;
pub fn ensure_close_on_exec(fd: impl AsFd) -> io::Result<()>;
/// `check` with "unknown": `Gone` only when no process has the pid (added by #131).
pub fn check_known(identity: &ProcessIdentity) -> Option<IdentityCheck>;
pub fn exit_signal_pipe() -> io::Result<File>;  // handlers for SIGTERM, SIGINT, SIGHUP
// Added by #454: the fork recorder.
/// A child: its parent pid is the pid of `parent`, and it did not start before `parent`.
/// `descendants_in` and `children_of` use it.
pub fn is_child_of(child: &ProcessFacts, parent: &ProcessIdentity) -> bool;
/// The live children of `parent`; empty when `parent` does not pass `check` after the read.
pub fn children_of(parent: &ProcessIdentity) -> Vec<ProcessIdentity>;
pub const HAS_FORK_WATCH: bool;                             // true on macOS only
pub struct ForkEvents { pub forked: Vec<u32>, pub exited: Vec<u32> }
pub struct ForkWatch { /* macOS: a kqueue with EVFILT_PROC (NOTE_FORK, NOTE_EXIT) and EVFILT_USER */ }
impl ForkWatch {
    pub fn new() -> Option<Self>;                        // None on Linux and Windows
    pub fn add(&self, process: &ProcessIdentity) -> bool; // false when gone or reused after the add
    pub fn remove(&self, pid: u32);
    pub fn wake(&self);                                  // ends a wait at once, from any thread
    pub fn wait(&self, timeout: Option<Duration>) -> ForkEvents; // None: no time limit
}

// process/stop.rs: the one stop procedure. Blocking, with no allocation of a runtime.
pub struct StopTarget {
    pub leader: ProcessIdentity, pub pgid: u32,
    pub recorded_descendants: Vec<ProcessIdentity>,
}
pub enum Graceful { No, Yes { signal: GracefulSignal, wait: Duration } }
pub struct StopReport { pub graceful_exit: bool, pub killed: u32 }
pub fn stop_tree(target: &StopTarget, graceful: Graceful) -> StopReport;

// process/watchdog.rs
/// `main` calls this first. If the hidden argument `--watchdog` is present, it runs
/// the watchdog loop and returns `true`, and `main` then exits.
pub fn run_if_requested() -> bool;
pub struct WatchdogLink { /* the write end of the pipe */ }
pub enum WatchdogEntry {            // one JSON line each, on the stdin of the watchdog
    Started { id: String, target: StopTarget },
    Descendants { id: String, descendants: Vec<ProcessIdentity> },
    Ended { id: String },
}
impl WatchdogLink {
    pub fn start(app_executable: &Path) -> Result<Self, ProcessError>;
    pub fn send(&self, entry: &WatchdogEntry);
    pub fn pid(&self) -> Option<u32>;   // added by #68
}
pub fn read_entries(reader: impl BufRead) -> BTreeMap<String, StopTarget>; // the loop of the watchdog

// process/sweep.rs
pub struct SweepReport { pub killed: u32, pub gone: u32, pub reused_pid: u32,
                         pub alive_core: u32 }   // alive_core: added by #68 (I3)
pub fn marker_for(core: &ProcessIdentity, random: &str) -> String;   // added by #68
pub fn core_of_marker(marker: &str) -> Option<ProcessIdentity>;      // added by #68
```

**The stop procedure** (`stop_tree`), the same code for each caller:

1. Read the process tree of the agent and add the recorded descendants. Do this before the first signal.
2. With `Graceful::Yes`: send the graceful signal and wait. The CLI then removes its own children. `Term` is graceful for the two CLIs. `Int` is not graceful for `codex app-server`.
3. `SIGKILL` the process group, after the identity check of the leader.
4. `SIGKILL` each process of step 1 that is still alive, each after its own identity check.

| Exit path | Caller | Graceful step |
| --- | --- | --- |
| The supervisor stops or restarts one agent (`driver.shutdown`) | `ChildControl::stop` | Yes |
| Normal quit, `SIGTERM`, `SIGINT`, `SIGHUP` | `stop_all`, or the signal handler | Yes, 3 s |
| Panic | The panic hook, `stop_all_blocking` | Yes, 3 s |
| Crash, `abort`, `SIGKILL`, Force Quit | The watchdog | No |
| The watchdog was also dead | `sweep` at the next startup | No |

**The record.** Before a start, the manager writes a `child_processes` row with a random marker and puts the marker in the variable `AICHATROOMS_CHILD_MARKER` of the child. Directly after the start it writes the pid, the process group and the start time, and sends `Started` to the watchdog. While a child lives, a task reads its process tree each 2 s and writes the list to `descendants_json` and to the watchdog. On macOS the fork recorder (`process/forks.rs`, issue #454) also adds each new descendant when its parent forks it, to the live entry and to the watchdog at once; the next poll writes the row. When the child ends under the control of the core, the manager writes `ended_at` and sends `Ended`. A task writes a heartbeat time to `app_meta` each 5 s.

**The watchdog** is the app binary with the hidden argument `--watchdog`. The manager starts it one time, before the first agent, in a session of its own, with a pipe as its stdin. The write end has close-on-exec, so no agent holds a copy. The watchdog keeps the open entries in memory. It does not open the database. When the read returns end of file, the core is dead: the watchdog runs `stop_tree` with `Graceful::No` for each open entry and exits.

**The startup sweep.** For each row with no `ended_at` whose core is dead (I3 below; a row of a core that is alive or unknown stays as it is):

1. `check` the recorded pid and start time.
2. `Reused`: send no signal to the pid and none to the group.
3. `Same`: `stop_tree` with `Graceful::No`.
4. `Gone`: no group signal (I2). A live member of the recorded group that is not a recorded descendant stays alive, and the sweep logs it. (Changed by #68: the first text killed each member that started before the last heartbeat. A group ID alone is not an identity.)
5. In each case, kill each recorded descendant that passes its own check.
6. Write `ended_at` with the reason `swept`.

Steps 1 to 5 are one call of `stop_tree` with `Graceful::No`: each of its signals follows an identity check.

Before step 1, the sweep deletes each row that ended more than 7 days ago (`sweep::ENDED_ROW_RETENTION`, `ProcessLog::prune_ended`; issue #169). Each start of an agent and each CLI run of a refresh adds a row, so with no prune the table grows with no limit. A row with no `ended_at` always stays: the sweep needs it. A failed prune only goes to the log. The prune needs no new index: `child_processes_open` is on `ended_at`.

**The invariants of the record (#68).** The record of a child has three copies: the live entry of the manager, the entry of the watchdog, and the `child_processes` row. They can differ from the real process tree (a child can end by itself, a future can be cancelled, a write can fail, the core can crash between two steps). Each cleanup path keeps these rules:

- **I1. A recorded descendant is stopped before its record goes, whichever way the leader ended.** `ChildControl::wait` looks for the exit of the leader (each 50 ms, through the handle, so also for a child whose start time was not read) before it reaps it. When the leader does not run any more, each child that it forked is a member of its group: `wait` signals the group through the handle that is not reaped (`signal_unreaped_group`), and repeats the signal each 1 ms until `killpg` finds no member (`ESRCH`; at most 200 ms), because a member can fork while a signal goes out. Then it reaps the child, and sends `SIGKILL` to each recorded descendant after its own check. Only then does it remove the live entry, send `Ended` and queue the end of the row. `stop` runs `stop_tree`, then `wait`. A drop does the same on a thread of its own (below). `stop_all` and `stop_all_blocking` run `stop_tree` first. Tests: `an_agent_that_exits_by_itself_leaves_no_recorded_descendant`, `wait_stops_an_unrecorded_group_member_of_an_agent_that_exits_by_itself`, `a_drop_stops_an_unrecorded_group_member_of_an_agent_that_exited`, `drops_while_the_agent_forks_leave_no_process_in_its_group`.
- **I2. No signal goes to a process unless its identity was checked directly before**: pid and start time (`signal`, `signal_group` with a live leader), or a child handle that is not reaped (`signal_unreaped_group`, `kill_on_drop`). A group ID alone is never an identity: the sweep and the watchdog give no group signal for a leader that is gone. The end of a row does not depend on the future of the caller: it goes to a queue with no await between the reap and the queue, and a task of the runtime of the manager writes it; a failed write stays in the queue, and the heartbeat task writes no heartbeat while the queue has an end. `wait` and `stop` are safe to cancel at each await. Tests: `the_heartbeat_is_written_and_the_sweep_kills_only_identified_group_members`, `the_end_is_recorded_when_wait_is_cancelled_or_dropped_without_a_runtime`, `signal_and_signal_group_send_nothing_for_reused_and_gone`, `sweep_sends_no_signal_to_a_reused_pid`.
- **I3. A sweep never acts on the rows of a core that is alive.** The marker of each row is `<core pid>.<core start time µs>.<32 hex>` (`sweep::marker_for`): the store has no column for the core, so the marker carries it, and the child gets it in `AICHATROOMS_CHILD_MARKER`. The sweep acts on a row only when that core is `Gone` or `Reused` by `platform::check_known`: `Gone` only when the system says that no process has the pid, `Reused` also when the pid belongs to a process of another user (`EPERM`; a core of this database runs as this user). A row of a core that is `Same` (this core, or a second instance on the same data directory), of a core whose facts the system does not give (for example a zombie on macOS), or with no core in its marker counts in `alive_core` and stays as it is. A row that does not decode is skipped and logged (`ProcessLog::open_children`, #131); it does not stop the sweep of the other rows. This module does not depend on a single-instance guard (#78). Test: `a_sweep_never_touches_the_children_of_a_live_core`.

**Decisions of #68.** These rules complete the contract above:

- **The panic hook and a panic that the core survives.** A panic in a tokio task ends only that task: tokio catches it, and the core continues. A panic on a thread that is not the main thread ends only that thread. Thus the panic hook stops the agents only for a panic that ends the process: a panic on the main thread (the thread with the name `main`, which runs the Tauri event loop), or any panic when the build has `panic = "abort"`. For another panic the hook only calls the earlier hook, which prints the message. The test `a_panic_in_a_tokio_task_does_not_stop_the_agents` shows it. A task that owns a `ChildControl` and panics drops it, and the drop stops that one child (below).
- **The signal handlers.** `install_exit_hooks` installs a handler for `SIGTERM`, `SIGINT` and `SIGHUP` that writes the signal number to a pipe (`platform::exit_signal_pipe`, made under the spawn lock). A thread of its own reads the pipe, runs `stop_all_blocking(QUIT_GRACE)` for each registered manager and exits with the code `128 + signal`. It needs no async runtime, so it works also when each worker thread is blocked. The ends go to the queue; the process can exit before a task writes them, and then the next sweep closes the rows (reason `swept`) with identity-checked steps only. The hooks are global to the process and are installed one time. Call `install_exit_hooks` after any other code that sets a panic hook. **Decision of #74:** the app ends gracefully on a signal. `process::set_exit_request(request)` gives the thread a request that must not wait; the app gives `AppHandle::exit(128 + signal)`, so that the exit events of Tauri run `Core::shutdown` (deliveries back with no counted attempt, the store closed, section 4.4). At the first signal the thread calls the request and starts a limit thread: after `GRACEFUL_EXIT_LIMIT` (7 s), or at a second signal, it stops the children and exits as above. With no request (a test, or a process with no app) the thread acts as above at once. The invariants I1 to I3 and the watchdog do not change.
- **A dropped `ChildControl` (changed by #131).** When the control is dropped before its end is complete, the drop moves the child handle to a thread of its own and returns. The drop does not block the async runtime, and the cleanup also runs while the runtime shuts down. The thread keeps the order of `stop` and `wait` (I1): `stop_tree` with `Graceful::No` (the tree is read before the first signal), `SIGKILL` through the handle, a wait (at most 5 s) until the leader does not run any more, the group signal through the handle until the group is empty (a child that the leader or a member forked during the kill is a member then), the reap, the recorded descendants, and then the end (reason `exited` when the child had ended by itself, else `stopped`). The live entry stays until the end, so the watchdog keeps the entry while the thread works. The first text sent the group signal before the leader was dead: a child that the leader forked at that moment survived (4 of 800 drops in review round 2 of #105). Prefer `stop` to a drop: `stop` gives the graceful step. A child whose end is complete gets no signal: `stop` and `wait` then return the same exit status.
- **The write of the end.** `wait` and `stop` wait at most 250 ms for the write of the row. When the database is busy, the task of the queue writes it later, so the row can lag the return of `wait`.
- **The graceful step and the group (P2-4 of the review).** When the leader ends in the graceful step, the group signal of step 3 needs a live leader. `ChildControl::stop` therefore calls `wait` after `stop_tree`, and `wait` signals the group through the handle when the leader does not run any more. `stop_all` and the exit hooks do not hold the handle: a member that starts in the group during their graceful wait, and that the recorder did not see, is stopped only by a task that waits on the child (I1) or by the drop of the control.
- **Zombies on macOS.** `proc_pidinfo` fails with `ESRCH` for a zombie (tested), so `facts` cannot give the start time of a zombie. A zombie thus counts as gone, and no code uses a zombie as an identity.
- **The record of descendants.** One read of the process list for each run (`descendants_in`). A recorded descendant stays in the list while it is alive, also when it leaves the tree (its parent died). The list goes to the row and to the watchdog only when it changed.
- **The fork recorder (issue #454).** A tool command in a new session is not in the group of its agent. When its parent ends (the agent is killed, or a shell that started `cmd &` exits), it also leaves the tree, and only the record links it to the agent. The poll alone gave a gap of up to 2 s. On macOS a thread of the manager (`fork-recorder`, `process/forks.rs`) watches each process of each tree with a kqueue (`platform::ForkWatch`, `EVFILT_PROC` with `NOTE_FORK` and `NOTE_EXIT`). At a fork it reads the children of that process (`platform::children_of`: `proc_listchildpids`, then the facts of each child and the check of the parent after the read), adds each new one to the live entry, sends `Descendants` to the watchdog and watches the new process too. The thread waits with no time limit. The manager wakes it (`ForkWatch::wake`, an `EVFILT_USER` event) directly after the live entry of a new child, at the end of a child and at the drop of the manager. At a wake the thread watches each new leader and reads the tree that the leader made before. With no child it does not wake. The thread sends no signal. It runs only when the manager has a runtime, as the poll. When the kqueue does not open on macOS, the core logs a warning one time and only the poll records. The poll stays: it removes the processes that ended, writes the row (also for a list that only the fork recorder changed) and keeps each descendant that the fork recorder added after its read. Linux has no fork watch for a normal user (the proc connector needs `CAP_NET_ADMIN`), so only the poll records there. Windows needs none: the job holds each descendant. The environment marker cannot replace the watch: macOS gives the environment of another process to no one, also not for a child of the core (`KERN_PROCARGS2` gives only the arguments; tested on macOS 27). Measured cost (debug build, macOS 27, 654 processes, 10 agents; measured with the first version, which also woke each 20 ms): 0.1 % of one core with no forks (now 0: no wake with no event); 4 % while each agent starts a background command each 50 ms; 22 % while the 10 agents fork about 4500 times each second in total. The record of a new process came 0.2 to 0.3 ms after its start (median), 1.6 to 2.4 ms at the 99th percentile, and at most 94 ms in the fork storm. One read of the full process list (the poll) took 0.45 ms. Tests: `a_group_kill_from_outside_before_the_poll_leaves_no_tool_command` (on Linux it checks the limit of the poll), `a_stop_before_the_poll_leaves_no_tool_command_that_left_the_tree`, `the_watchdog_stops_a_tool_command_that_left_the_tree_before_the_poll`, `a_daemon_that_the_agent_starts_ends_with_the_agent`, and the unit tests `a_child_whose_parent_exits_is_recorded_while_the_parent_lived`, `a_stale_entry_records_nothing_and_a_live_entry_keeps_its_watch`, `children_of_gives_nothing_for_a_parent_that_is_not_the_recorded_process`, `the_fork_watch_refuses_a_process_that_is_not_the_recorded_one`.
- **A child is never older than its parent (review of #454).** A parent pid alone is not proof of descent: a debugger that attaches to a running process becomes its parent (`ptrace`). The poll (`descendants_in`) and the fork recorder (`children_of`) take a process as a child only when it did not start before its parent (`platform::is_child_of`). A step back of the clock can thus hide a real child, but the core never records a process that is older than its parent. Test: `a_process_older_than_its_parent_is_not_a_descendant`.
- **A daemon that an agent starts ends with the agent (owner decision of 24 December 2026, #454).** A process that an agent or a CLI run starts is a process of that agent, also a daemon that leaves the tree (for example an ssh control master or the server of a build tool). Each recorded process ends with its agent, as I1 says. On macOS the fork recorder records a daemon when each of its parents lives some tenths of a millisecond after its fork; a launcher that waits until its daemon is ready gives that time. A daemon that ran before the agent is never touched: it is not a descendant. Test: `a_daemon_that_the_agent_starts_ends_with_the_agent`.
- **The start.** A failed start queues the end of its marker row (reason `exited`). When the `started` row cannot be written, `spawn` stops the child and returns `ProcessError::Store`: no agent runs without a record. The watchdog gets `Started` before the `started` row is written.
- **The pipe of the watchdog.** macOS has no `pipe2`. The standard library makes a pipe and sets close-on-exec in a second call, so a spawn on another thread between the two calls gets a copy of the write end. Each spawn of the manager and of the watchdog holds one lock (`watchdog::spawn_lock`). After the start, `ensure_close_on_exec` checks the write end. The short commands of `cli_env` do not hold the lock: a copy in one of them delays the end of file only until its time limit.
- **The writer of the link (P2-6 of the review).** `WatchdogLink::send` never blocks on the pipe: it changes the wanted state (the open entries) and wakes a writer thread. The writer writes the difference between what the watchdog has and the wanted state (`Ended`, `Started`, `Descendants`), outside the lock. A watchdog that does not read blocks only the writer. There is no queue that can be full: the memory is one entry for each open child, and changes while the writer waits are joined into one difference. A drop of the link lets the writer write the last difference, then closes the pipe: the watchdog stops each entry that is still open and exits.
- **A watchdog that dies before the core.** The monitor thread waits for the watchdog. When it exits while the link lives, the thread starts a new one (after 100 ms, doubled after each failure, at most 10 s). The writer then writes the full state to it.
- **The heartbeat.** The manager writes it each 5 s, after the queued ends. The sweep does not use it any more (I2 replaces the time bound of step 4). This changes the acceptance item "the sweep uses the last heartbeat" of #68.
- **`StopReport::killed`** counts each live process that got `SIGKILL` in step 3 (each member of the group, counted before `killpg`) or in step 4, one time each.
- **The tests.** `tests/process_cleanup.rs` has `harness = false`: the binary is also the stand-in agent and the parent core, and it runs the real app binary as the watchdog (`CARGO_BIN_EXE_ai-chatrooms`).
- **Limits.** A process that the tree starts in the few milliseconds between the read of the tree and the kill of its parent is not found. A process that leaves both the tree and the group (a new session) before the recorder saw it is not found. On macOS the fork recorder sees a new process some tenths of a millisecond after its fork (some milliseconds under load, see "The fork recorder"), while its parent lives. A process is then missed only when its parent ends in that time (for example a fast double fork), or when it starts between the spawn of its agent and the watch of the leader (the time of one wake of the thread, some tenths of a millisecond) and its parent ends in that time. On Linux the gap stays up to 2 s (the poll). After a crash of the core with no watchdog, the sweep has only the row, which the poll writes each 2 s. A daemon whose parents end directly after their forks (a fast double fork) can leave the tree before the fork recorder reads it; on Linux each daemon that leaves the tree before the poll does. After a crash with no watchdog, a group member that was not recorded stays alive (I2). `WatchdogLink::send` only changes the wanted state, and the writer thread writes `Started` some microseconds later (some milliseconds under load): a crash of the core in that gap, before the `started` row, leaves the child with no watchdog entry and a row with no pid, which the sweep counts as `gone`. Since #141 the CLI runs of a refresh (section 6, "CLI runs") have the same gap; the watched launcher that they used before had none. A CLI run is short and exits by itself, so the gap stays open (issue #169): such a CLI ends by itself, and only a helper that it leaves can stay alive. A drop of a `ChildControl` just before the process of the core exits can leave the cleanup thread unfinished. The watchdog then has the entry (it is still open) and stops the recorded processes; when the thread already killed the leader, the watchdog gives no group signal, so a group member that was not recorded can stay alive.

The driver gives the graceful step its best chance: the Codex driver closes stdin before `stop`, and each driver sets `ChildSpec.graceful`. Wave 0 ships `ProcessManager` with a plain body (a new process group, `kill_on_drop`, the stop procedure in `stop` and `stop_all`, no record, no watchdog, no exit hooks, an empty sweep). Because `signal_group` needs `facts` and `check`, wave 0 also ports each function of `platform.rs` and a plain `stop_tree` from spike #18. The issue "Process cleanup" replaces the body. The spike did not test these points, so they are acceptance tests of that issue: the panic hook and the signal handlers on a tokio runtime, a Tauri core, more than one agent at the same time, the record in SQLite, the entries on the pipe, and the heartbeat. The Linux code of `platform.rs` must compile. It was never built or run on Linux.

## 5. Bus MCP server (`bus_mcp/`)

### 5.1 Transport and identity

- `axum` with the Streamable HTTP server of `rmcp`, on `127.0.0.1` and a random port. The server name is `room`.
- The URL of a member is `http://127.0.0.1:<port>/mcp/<token>`. The token is 32 random bytes as 64 hex characters.
- **The boundary is loopback, the member token and the process of the bind** (#431, `docs/design-agent-identity.md`, section 7). Each local process can connect to the port. Only a process with a token can call a tool. Where the bus runs the peer check (macOS in v0.2.0, `platform::PEER_CHECK_ON`), a token works only from the process that the driver bound to it (or one direct child of that process that it learned before the seal). The rules for connections follow one principle: a connection that has not proved a valid token costs the server almost nothing, and takes the place of a connection that did only when no connection with no valid request is open (each other connection is proven or busy).
- The layer in front of `rmcp` checks each request in this order. Each refusal has an empty body and `connection: close`, so the connection closes after it.
  1. The path is `/mcp/<token>` with a valid token. Else `404`, also for each other path. A caller with no token thus learns nothing from the other checks.
  2. The peer check (#431, `docs/design-agent-identity.md`, section 7.1), only where the bus runs it. A proof for the pair of this connection and the bound process passes at once. Else the request takes a place of the bind slot of its token (at most `MAX_PEER_PENDING` for each slot) and waits for the bind; both waits together end at `BIND_WAIT` from the start of the step. The bound process (its leader while it learns) must be live, and the lookup of the owner of the client socket (in `spawn_blocking`, at most `LOOKUP_LIMIT`) must name a process that `PeerProcess::learn` accepts. After each wait the bus resolves the token again: a token that was revoked meanwhile gets the `404` of an unknown token. Each other failure, also an error or the time limit of the lookup, gives `404` (fail closed). Only the first refusal of each token, bound record, phase (before and after the seal) and class writes a warning (the member and the class, never the token) and sends a `BusEvent::PeerRefused` to the supervisor (`try_send` only); each later one writes a debug line only. When no candidate holds the socket, only the first such refusal of a phase reads each process for the class; each later one looks only in the tree of the member: the leader, the bound identity and their descendants (class "in the tree", "unknown" on an error or the time limit, or none), and not after the report "in the tree" of the phase. The learn step runs after the lookup, outside its thread, and only while the slot still holds the process of the check. A refused request takes no member slot. The peer check comes before `Host`, `Origin`, the method and the member slot.
  3. Exactly one `Host` header, `127.0.0.1:<port>` or `localhost:<port>`, a request target with no authority (`POST http://...` is refused), and no `Origin` header. Else `403`. This refuses a browser: a browser sends `Origin` with each `POST`, also from a form or a "no-cors" request, and a page that uses DNS rebinding sends its own host name. The CLIs send no `Origin` (not tested). The `rmcp` configuration repeats the checks (`allowed_hosts` with the port, `enforce_origin_validation`).
  4. The method is `POST`. Else `405` with `Allow: POST`. A browser can send a `GET` or a `HEAD` with no `Origin` (an image, a link), so this check does not depend on `rmcp`.
  5. The member has fewer than `MAX_MEMBER_REQUESTS` requests in progress. Else `429`.
- The layer gives `rmcp` a new request (`mcp_request`): the path `/mcp` with no token and no query, the method, the version, the headers, the body, and the `MemberRef` as the only extension. `rmcp` and the tools thus never see the token. The tool handler reads the `MemberRef` from the extensions of the HTTP request (`http::request::Parts`; issue #65 confirmed this with `rmcp` 3.12.1, section 10), and refuses a request whose path is not `/mcp`.
- `rmcp` runs stateless (`legacy_session_mode: false`, `json_response: true`, `NeverSessionManager`): no MCP session, and one JSON response for each call. Thus no session expires while an agent is idle, and no session stays after its token is revoked.
- Other answers. Before the layer, `hyper` answers a URI that is too long with `414`, more than 100 headers or a head over `READ_BUFFER_BYTES` with `431`, and a request that it cannot parse with `400`, each with an empty body. After the layer, `rmcp` answers a caller with a valid token with a short text body: `400` (a JSON-RPC batch, bad JSON), `413` (a body over `MAX_REQUEST_BYTES`, 256 KiB), `500` (a body that it cannot read). No answer holds a token.

**Connections and limits.** The server accepts each connection itself and serves it with `hyper` (HTTP/1.1 only). A test sets each value (`Limits`). The production values:

| Limit | Value | Rule |
| --- | --- | --- |
| `MAX_CONNECTIONS` | 64 | At the cap, a new connection replaces a connection with no request in progress, in this order: a connection that made no valid request, the oldest accept first, whatever it sent (nothing or a part of a head); else a connection that made a valid request, the one idle for the longest time first. Only when each connection has a request in progress is the new one closed. |
| `FIRST_HEAD_LIMIT` | 3 s | From the accept to the first full request head. Then the connection closes. A slow head does not extend it: the time counts from the accept, not from the last byte. |
| `IDLE_LIMIT` | 30 s | For a connection that made a request with a valid token: from the end of a handler to the next full request head. The time includes the write of the answer, so a client that does not read its answers is closed. |
| `REQUEST_LIMIT` | 30 s | A full request: the body and the tool. Then `408`. It is more than two times `ANSWER_LIMIT` and less than the 60 s of the CLIs (a `const` assertion). |
| `MAX_MEMBER_REQUESTS` | 4 | Requests in progress of one member, over all its connections. One more gets `429`. Thus one agent cannot hold the connections of the others with slow bodies. |
| `READ_BUFFER_BYTES` | 16 KiB | `hyper` reads at most this much ahead of the request in progress: a bound on pipelined requests. A longer head gets `431`. |
| `STOP_GRACE` | 2 s | After a stop, the time for a `503` to go out. Then each connection that is left is aborted. |

At the cap the server writes one warning at the start of an episode, at most one each `PRESSURE_LOG_INTERVAL` (10 s) while it lasts, and one with the counts of replaced and refused connections at its end. An episode ends only when the count of connections stayed below the cap for `PRESSURE_LOG_INTERVAL`, so a count that goes over the cap and back gives no new line. `const` assertions keep each production limit in a safe range (for example `MAX_CONNECTIONS` from 16 to 128, below the 256 file descriptors of a GUI app on macOS).

The timer of a connection: while a request is in a handler, no time limit runs (the `REQUEST_LIMIT` of the handler applies). When the handler returns, the idle time starts: `FIRST_HEAD_LIMIT` for a connection that made no valid request, else `IDLE_LIMIT`. A request that starts late in the idle time is not cut. A connection counts as busy from the start of `handle`, also before the token check; this is safe only because no step before the `404` of an unknown token waits. A request with a valid token can wait at most `BIND_WAIT` for its bind, and at most `MAX_PEER_PENDING` such requests wait for each bind slot; a request with no valid token still waits for nothing. When the HTTP request ends first (`408`, or the client closes the connection), the tool of the request ends too, so a member never has more tools at work than `MAX_MEMBER_REQUESTS`. A `send` that reached the hub is still committed: the hub keeps the post when the reply is dropped. The agent must call `read_log` before it sends again.

**What a local process with no token can still do.** Loopback and the token are the boundary. Each local process can connect to the port, also a process of another user of the machine. A process with no token:

- Cannot call a tool, read a room, or learn if a token is valid: each request with no valid token gets `404`, and its connection closes. The `403`, `405` and `429` checks come after the token check.
- Cannot take the place of a connection that made a valid request while a connection with no valid request and no request in progress is open, also while the next head of the proven connection is half sent. When each other connection is proven or busy, a new connection with no token replaces the proven connection that is idle for the longest time; that needs about `MAX_CONNECTIONS` open member connections. It cannot make a member get `429`.
- Can replace a new connection of a member before the connection task reads its first request head. A new connection of a member goes only after each older connection with no valid request, whatever that connection sent. Thus a flood must make, in that short time, as many accepts as there are older connections with no valid request and no request in progress: at most the cap, fewer when proven or busy connections fill the cap. Bytes give an attacker no better place: a part of a head is not a class of its own. The review of `883f439` measured this order: with a cap of 4, 15 of 34 requests on new connections got a reset (about 18 000 connections a second); with the cap of 64, 0 of 73 and 0 of 22 (about 25 000 connections a second). A reset of a new connection before any answer means that no request ran: the client can send again.
- Can make the server do work: each connection costs one accept and one task. A flood uses CPU of the core, fills the listen queue of the port, and uses the ephemeral ports of the machine (each closed connection holds a port in `TIME_WAIT`).

Availability against a hostile local process is not a goal (PRD 12). The tests open a few hundred connections in one run, with small caps.

**Stop.** `stop` and a drop of the server revoke each token. `stop` closes each connection with no request in progress at once (idle, or a part of a head or a body before the handler), gives a request in progress `503`, waits for it at most `STOP_GRACE`, and stops the tool of the request. A second `stop` waits until the first one ends. A drop closes each connection at once, with no answer or with a `503`: `Drop` sends the stop signal before it aborts the serve task, and on a multi-thread runtime a request in progress can answer `503` first. A `send` in progress at a stop gets `503` while the hub can still commit the post: the agent must call `read_log` before it sends again. The same is true for a `408` of a `send` whose body arrived just before `REQUEST_LIMIT`. An answer in its write at a stop can be cut (only a large `read_log` result is long enough).
- `send`, `members` and `read_log` do not wait (PRD 9). A tool waits at most `ANSWER_LIMIT` (10 s) for the hub or the store, then gives a tool error ("Answers in time" below). The CLIs end a silent call after 60 s.

```rust
pub struct MemberRef { pub member: MemberId, pub room: RoomId }

/// The supervisor gets member URLs through this trait.
pub trait BusEndpoints: Send + Sync {
    /// Makes a new token for the member and revokes its earlier token. `NoRandom` when
    /// the OS gives no random bytes: then the member has no token. Never a URL with no token.
    fn issue(&self, member: &MemberRef) -> Result<BusUrl, BusError>;
    fn revoke(&self, member: &MemberId);
    /// Issue #361: the text with each member token replaced by `<token>`.
    /// The bus server finds each live token of its table, also a bare one;
    /// the default finds a token path in the token format only.
    fn redact(&self, text: &str) -> String { tokens::redact_token_paths(text) }
}

pub struct BusServer { /* TokenTable, HubHandle, Store */ }
impl BusServer {
    pub async fn start(hub: HubHandle, store: Store) -> Result<Arc<Self>, BusError>;
    pub fn port(&self) -> u16;
    /// Ends the serve task. After it, a URL of this server gets no connection.
    /// A drop of the last `Arc` also ends the serve task. Safe to call two times.
    pub async fn stop(&self);
    /// The tool logic with no HTTP. Tests and FakeDriver use it.
    pub async fn call(&self, member: &MemberRef, tool: &str, args: serde_json::Value) -> ToolOutcome;
    /// The member of a URL that this server issued and did not revoke. A fake bus finds
    /// the caller of `call` with it (#75).
    pub fn resolve(&self, url: &BusUrl) -> Option<MemberRef>;
    pub fn local_addr(&self) -> SocketAddr;   // always 127.0.0.1
    pub fn is_running(&self) -> bool;         // false after `stop`
}
impl BusEndpoints for BusServer {}
pub type ToolOutcome = Result<serde_json::Value, ToolError>;
pub struct ToolError { pub message: String }      // ToolError::new(text)
pub enum BusError { Bind(io::Error), NoRandom(String), Serve(String),
                   NotImplemented(&'static str) }   // NotImplemented: permanent, never returned
pub const SERVER_NAME: &str = "room";
```

**Tokens live in memory.** The supervisor calls `issue` before each `start` and each `resume`, so each process start has a new token. Two exceptions (#431, `docs/design-agent-identity.md`, section 7.2): the #490 retry of the Claude driver starts a second process with the same token, and the Codex driver binds each token of a thread to the one shared app-server process. A bind slot takes a new process only when the leader of the process that it holds is gone; the same record again changes nothing. `TokenTable` keeps only the SHA-256 hash of each token, with its `MemberRef`, one entry for each member. A lookup compares the hash of the request token with each entry in constant time. `Debug` shows only the count. `stop` and a drop of the server revoke each token. A token is thus valid only while the core runs and the member is active. An agent process that outlives a crashed core holds a dead token and gets `404`. `members.token_hash` stays in the schema for the deferred external members (section 10, item 5).

**Answers in time.** These tool errors add to the texts of section 5.3:

| Case | Text for the agent |
| --- | --- |
| The hub does not answer `send` in `ANSWER_LIMIT`. The hub can still commit the message. | `the room did not answer in time; call read_log to see if the message is stored before you send it again` |
| The store does not answer a read in `ANSWER_LIMIT` | `the room did not answer in time; try one more time` |
| The store refuses a read | `the room cannot read the log now; try one more time` |
| A caller that is removed, or not in the room of its token, calls `members` or `read_log` | `you are not a member of this room now; do not use the room tools again` (a `send` of such a caller goes to the hub, which refuses it) |
| A tool name that the server does not have | `unknown tool "route"; the tools are: send, members, read_log` |
| An argument of a JSON type other than the schema type, also `null` (a number with a zero fraction, such as `20.0`, is an integer) | `invalid arguments: limit must be an integer` |

An `invalid arguments` reason repeats a part of the input (for example an unknown field name) with each character that is not printable ASCII escaped (`\u{1b}`), and cut to 200 characters.

**Size of `read_log`.** One result holds at most 100 messages of at most 32 KB each: about 3.3 MB of JSON, more with escapes. Issue #415 changed this: the rows of one result have at most 100 000 bytes, and the result says how many rows it left out (`docs/design-m5.md`, section 7.5; `docs/drivers.md`, "Size of a bus tool result (#415)").

### 5.2 Tools in M1

`tools/list` returns these three tools. The moderator tools are M2.

**`send`**

```json
{ "type": "object", "required": ["to", "body"], "additionalProperties": false,
  "properties": {
    "to":       { "type": "array", "items": { "type": "string" },
                  "description": "Member names. An empty list gives nobody a turn. The human reads the room and gets no turn." },
    "body":     { "type": "string", "minLength": 1,
                  "description": "Markdown. At most 32 KB. No control characters other than tab, line ends and form feed, and no hidden text: remove ANSI colour codes from terminal output." },
    "kind":     { "type": "string", "enum": ["message", "task", "result", "question", "fyi"],
                  "default": "message" },
    "reply_to": { "type": "integer", "minimum": 1, "description": "The seq of the message that this answers." } } }
```

Result: `{"seq": 42, "delivered_to": ["reviewer"], "to_human": false}`.

- `delivered_to` names the agents that get a turn. The human is never in it.
- `to_human` is `true` when `to` names the human. The human gets no delivery and no turn, but sees the message in the timeline. Thus `{"delivered_to": [], "to_human": true}` means "the human got it".
- The tool description of `send` has this sentence: "`delivered_to` names the agents that get a turn. `to_human` is true when the human got the message: the human reads the room and gets no turn."

What `send` returns in each case (the sender is the agent `impl`; `reviewer` is an agent):

| `to` | `kind` | `delivered_to` | `to_human` | Routing state |
| --- | --- | --- | --- | --- |
| `["reviewer"]` | not `fyi` | `["reviewer"]` | `false` | `addressed` |
| `["human"]` | not `fyi` | `[]` | `true` | `addressed` |
| `["human", "reviewer"]` | not `fyi` | `["reviewer"]` | `true` | `addressed` |
| `[]`, or only `["impl"]` | not `fyi` | `[]` | `false` | `needs_routing` (the human sees the flag) |
| `["reviewer"]` | `fyi` | `[]` | `false` | `stored_only` |
| `["human"]` | `fyi` | `[]` | `true` | `stored_only` |

Owners of the field (decided):

- **#64 (hub actor, merged)** added `to_human: bool` to `PostReceipt` in `model/view.rs` (`toHuman` in TypeScript, section 8.1). The hub actor fills it from `CheckedDraft::to_human()` (section 4.1).
- **#65 (bus)** returns `PostReceipt.to_human` as `to_human` in the result of `send`, and uses the tool description above and the schema descriptions of `to` and `body`.

A leading `@` on a name is removed. The sender's own name in `to` is ignored. `all` is refused for an agent in M1.

**`members`**: no parameters. Result:

```json
{ "members": [ { "name": "impl", "role": "implementer", "kind": "agent", "provider": "<provider id>", "state": "idle" } ] }
```

**`read_log`**

```json
{ "type": "object", "additionalProperties": false,
  "properties": {
    "since_seq": { "type": "integer", "minimum": 0, "description": "Return messages with seq greater than this." },
    "limit":     { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
    "from":      { "type": "string", "description": "Only messages of this member." } } }
```

Result: `{"messages": [{"seq": 41, "from": "impl", "to": ["reviewer"], "kind": "task", "reply_to": 38, "body": "..."}]}`, in `seq` order. With no `since_seq`, the result is the last `limit` messages.

Each result is one MCP text block that holds the JSON. Until issue #415 the result also had the same value as `structuredContent`.

### 5.3 Tool errors

A tool error is a normal MCP result with `isError: true` and one short text. It tells the agent what to do. The text is the `Display` of `HubError`:

| `HubError` | Text for the agent |
| --- | --- |
| `RoomClosed` | `the room is closed; do not send more messages` |
| `UnknownMember` | `unknown member "reviwer"; members are: impl, reviewer, human` |
| `EmptyBody` | `the body is empty` |
| `BodyTooLarge` | `the body has 40112 bytes; the limit is 32768. Put the content in a file and send the path` |
| `AllNotAllowed` | `only the human can send to all; name the members` |
| `UnknownReplyTo` | `reply_to 99 is not a message of this room` |
| `InvalidArguments` (schema) | `invalid arguments: <reason>` |
| `InvalidArguments` (refused characters in the body) | `invalid arguments: the body has 4 characters that a message cannot have: U+001B (escape, starts an ANSI colour code) 4 times, first on line 2. Remove each of them and send the message again. To keep terminal output, remove each full colour code: ESC, then "[", digits and ";", then a letter, for example ESC[32m. For a terminal link, remove from ESC] to the next BEL or ESC\. Tab, line feed, carriage return and form feed are permitted.` |
| `InvalidArguments` (a long row of hidden characters) | `invalid arguments: the body has 9 hidden characters with no visible character between them: U+200B (hidden) 9 times, first on line 1. A message can have at most 8 hidden characters in a row, and 1 more for each line feed in the row. Remove them, or put visible text between them, and send the message again.` |
| `InvalidArguments` (too many hidden characters in total) | `invalid arguments: the body has 67 hidden characters and 2 visible characters: U+200B (hidden) 67 times, first on line 1. A message can have at most 64 more hidden characters than visible characters. Remove the hidden characters, and send the message again.` |
| `KindNotAllowed` | `only the app can send the kind system` |
| `NoRecipient` (the human only) | `name at least one recipient` |
| `Store`, `Stopped` | `the room cannot store the message now; try one more time` |

An agent and the human both get `KindNotAllowed` for the kind `system`. The composer does not offer `system`.

**The body rule** (`hub/validate.rs`, PRD 9). It applies to each sender, the human too. A body that breaks it is not stored: the sender gets the error and sends again. The hub never changes a body.

The rule is hygiene. It keeps terminal codes out of logs, keeps the text that a person sees in the timeline the same as the text that a model reads, and refuses long hidden text. It does not make a sender authentic. A body can hold line feeds, and so can copy a header line of the turn input (`#99 from human, task:`). The format of the turn input alone guarantees which member sent each message (#92: a random boundary token for each turn). The turn input does not depend on this rule or on any list of characters. The UI shows each body as text, never as HTML, and no log line prints a body raw (a lone carriage return is permitted, and a terminal shows only the text after it).

Three sets of characters (`is_invisible`, `is_blank`, `is_hidden`):

- **Invisible**: the property White_Space, the general categories Cc and Cf, the property Default_Ignorable_Code_Point, and the blank letters. The code holds the ranges of Cf and Default_Ignorable_Code_Point of Unicode 16.0 (Cf is the same in Unicode 17.0). A test compares the code with the tables of `regex-syntax` (Unicode 16.0, an independent source) for each code point that the tables know. The standard library of the toolchain can know a newer Unicode version: the test skips the code points that are unassigned in Unicode 16.0, so a newer toolchain alone does not make it fail. A format character that a later Unicode version adds is visible for this rule until the ranges change. The few prepended concatenation marks of Cf (for example U+0600) have a glyph, but they are invisible for this rule.
- **Blank**: white space and the blank letters U+2800 BRAILLE PATTERN BLANK and U+16FE4 KHITAN SMALL SCRIPT FILLER. A blank character has width and shows nothing. It is not hidden.
- **Hidden**: invisible, not blank and not refused. A person sees nothing, and a model reads it. Examples: U+200B, U+200C, U+200D, U+2060, U+FEFF, U+00AD, U+034F, the variation selectors, the Hangul fillers, the unassigned default-ignorable code points.

The checks, in this order. Each one has an attack that no other check stops:

| Check | Error | The attack that it stops | The honest cost that remains |
| --- | --- | --- | --- |
| At most `MAX_BODY_BYTES` bytes | `BodyTooLarge` | A body too large for a turn input (PRD 7.1). | Large content must go in a file. |
| No escape U+001B | `InvalidArguments` | An ANSI escape code moves the cursor or erases text in a terminal or a log. | Pasted terminal output with colour codes: the error tells how to remove each full code. |
| No other control character (Cc), except tab, line feed, carriage return and form feed | `InvalidArguments` | Terminal control, and NUL, which breaks C strings and some tools. | Rare. A vertical tab or a bell in pasted output. |
| No bidirectional control: Bidi_Control except the marks U+061C, U+200E and U+200F (that is U+202A to U+202E, U+2066 to U+2069) | `InvalidArguments` | "Trojan Source": the order of text that a person sees differs from the order that a model reads. | Text copied from a UI that adds isolates or embeddings, for example a phone number. The error names them, so one retry is sufficient. |
| No U+2028 and U+2029 (Zl, Zp) | `InvalidArguments` | A renderer shows a line break that the model does not read as one. | Rare. Some text copied from a word processor. |
| No tag U+E0000 to U+E007F | `InvalidArguments` | "ASCII smuggling": a model reads tags as ASCII, and a person sees nothing. | The three tag flags of Unicode (England, Scotland, Wales). |
| No interlinear annotation U+FFF9 to U+FFFB | `InvalidArguments` | A renderer can hide the annotated text. | None known. |
| No deprecated format character U+206A to U+206F | `InvalidArguments` | A renderer that supports them changes the shaping of the text after them, for example the digits that it shows. | None known: deprecated since Unicode 3.0. |
| At least one visible character | `EmptyBody` | A message with no content that starts a turn for each recipient. | A body of only a prepended concatenation mark (U+0600, U+06DD). |
| At most `MAX_HIDDEN_RUN` = 8 hidden characters in a row, and 1 more for each line feed in the row | `InvalidArguments` | A long hidden payload after a short visible text, for example 10 000 zero-width characters or variation selectors that hold bytes ("emoji smuggling"). | Hidden text with more than one hidden character on each line and no visible character, for example a byte order mark and a zero-width space on each of many lines. |
| At most `MAX_EXTRA_HIDDEN` = 64 more hidden characters than visible characters in the body | `InvalidArguments` | A long hidden payload that line feeds carry past the row limit, for example `ok` + 6 000 line feeds + 6 000 variation selectors, or `ok` + 8 000 lines of one U+FE01. A Markdown renderer shows only `ok`. | A body of only emoji sequences with more than 64 more hidden than visible characters, for example 65 or more flag sequences of 2 visible and 3 hidden characters and nothing else. More than 64 separator lines of U+200B or U+FEFF with little text. |

A *row* is the text between two visible characters, or between a visible character and the start or the end of the body. Blank characters and line feeds in a row do not end it. Blank characters give no allowance; each line feed gives an allowance of 1. Thus a Braille drawing with rows of blank cells, nine lines that hold only U+200B, and the `cat` of nine files that hold only a byte order mark pass. The longest row in other honest text has about 3 hidden characters, for example U+FE0F U+200D in an emoji sequence. Persian (U+200C), Devanagari and emoji sequences (U+200D), emoji (U+FE0F), CJK ideographic variation sequences (U+E0100 to U+E01EF), Mongolian (U+180B to U+180F) and a byte order mark at the start of a file pass.

The unassigned default-ignorable code points (U+2065, U+FFF0 to U+FFF8, U+E0080 to U+E00FF, U+E01F0 to U+E0FFF) are hidden, not refused. A refusal would stop nothing that the row limit and the variation selectors do not already permit, and it would refuse honest text when a later Unicode version assigns them.

What the rule does not stop:

- A sender can hide about as many hidden characters as the body has visible characters, plus 64: at most 8 in a row, and 1 more for each line feed in the row. For example one variation selector after each letter can hold one byte, which a person does not see and a model can decode when it is told how. The two limits stop a long hidden payload after a short visible text, also when line feeds carry it.
- Text that a person sees but reads wrongly: look-alike letters of other scripts, combining marks, a long line of spaces. The body is Markdown, and the UI renders it.
- A copy of a header line of the turn input (see above).

The error text names each different refused character with its kind, its count and the line of its first occurrence. Lines count from 1, at each line feed only. It names at most 5 characters and counts the others, so that a hostile body cannot make a long error, and it repeats no character of the body. An agent can thus remove all of them in one retry. For a long row it gives the number of hidden characters and line feeds of the first long row, its characters, the number of other long rows, and what to do: "Remove them, or put visible text between them". For too many hidden characters in total, it gives the two counts and each hidden character with its count and first line. When the row or the body has U+FEFF, the text says that U+FEFF is the byte order mark of a pasted file.

**Room names** use the same refused characters, and also refuse each control character (also tab and line feed), white space at the start or the end, and a name with no visible character. An invisible character at the start or the end is permitted: many emoji end with U+FE0F, and a person cannot see or remove it alone. A room name has at most 8 hidden characters in a row (no line feed allowance) and at most 8 more hidden characters than visible characters (`MAX_EXTRA_HIDDEN_IN_NAME`), so a name of only one flag sequence passes and a name with 78 variation selectors does not.

The unique check compares a key (`room_name_key`): case folded, with no hidden character, and with each row of blank characters and Hangul fillers as one space, with no space at an end. The stored name stays as the human typed it. The case fold (`fold_case`) is the lowercase of the uppercase of the lowercase, from the standard library with no new dependency. It gives the full case folding of Unicode for `ß`, `ẞ` and `SS`, the final sigma, ligatures such as `ﬁ`, the long `ſ` and `İ`; it differs only for the dotless `ı`, which matches `i`. Thus `billing` with U+200B or U+FE0F, `My Room`, `my` U+00A0 `room`, `my  room`, `my` U+3164 `room`, `STRASSE` and `straße`, and `ΟΔΟΣ` and `οδος` collide, and `my room` and `myroom` do not. The error of a collision names the room that exists and shows both names as plain text (only `\` and `"` are escaped): `the name "…" is too much like the room "…": the comparison ignores case, hidden characters and the number of spaces; use a different name`.

What the key does not do, and which honest names it costs:

- It does not normalise: `café` in NFC and in NFD, full-width letters and look-alike letters of other scripts can both exist. Follow-up: normalise the key with NFKC. The crate `unicode-normalization` is in `Cargo.lock` but is not a dependency of the core.
- Names that differ only by hidden characters collide, also when they look different: an emoji ZWJ sequence and its parts (the man technologist U+1F468 U+200D U+1F4BB and a man and a laptop; a family and its people; the rainbow flag and a white flag and a rainbow), a text heart and an emoji heart (U+2764 with U+FE0E, U+FE0F or none), Persian names that differ by U+200C, Devanagari and other Indic forms that differ by U+200D or U+200C, Mongolian forms that differ by a free variation selector, and CJK forms that differ by an ideographic variation selector. A soft hyphen (`co` U+00AD `op` and `coop`) collides, which is the purpose.
- The dotless `ı` matches `i`, so `ıstanbul` and `istanbul` collide.

### 5.4 What each driver passes

This is from `docs/drivers.md`, "One tested answer for each row of PRD 6.2". The driver does it on each `start` and each `resume`.

| | Claude driver | Codex driver |
| --- | --- | --- |
| Where the URL goes | A file `{"mcpServers":{"room":{"type":"http","url":"<bus URL>"}}}` in `scratch_dir`, mode 0600, removed when the process exits. `--mcp-config <file>`. | `config.mcp_servers.room` on `thread/start` and `thread/resume`: `{"url": "<bus URL>", "required": true, "default_tools_approval_mode": "approve"}`. On stdin only. |
| Only the bus | `--strict-mcp-config` | `config/read {cwd}`, then `{"enabled": false}` for each server name, and `"features.apps": false` |
| No request for a bus tool | `--allowedTools mcp__room` | `default_tools_approval_mode` above |
| No write to the settings of the CLI | No known write | `config.projects.<cwd>.trust_level: "trusted"`. Without it, `thread/start` on Full auto writes a trust entry to the user's `~/.codex/config.toml` (`docs/drivers.md`, "Project trust (#194)"). |
| Check before `SessionReady` | The `mcp_status` control reply: `room` is connected and is the only server | The started servers: only `room` |
| Other | `ENABLE_TOOL_SEARCH=false` in `extra_env`. A different flag follows each variadic flag. | Remove the token from each error text about the bus server. |
| The bind of the token (#431) | `Session::spawn` binds `cfg.bus_url.peer()` to a `PeerProcess` of `child.control.identity()` before its first `await`. The driver seals it after the `mcp_status` check passed. The #490 retry binds the second process (the first leader is gone). | The server keeps one `PeerProcess` for its app-server. The driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`, and seals it at the first start check that passes on that process. |
| The cause of a bus error (#431) | When the bus refused a request of this CLI (`BusPeer::refused`), a `StartCheck::BusConnection` message and the check of a `system/init` with no bus end with `bus_mcp::PEER_REFUSED_CAUSE` (`docs/design-agent-identity.md`, section 7.5). | The same for a `StartCheck::BusConnection` message. |
| Proxy (#431, R3) | `NO_PROXY` and `no_proxy` in `extra_env`: each value of the user and the loopback names (`drivers::loopback_no_proxy`) | The same, in `extra_env` of the app-server process |

The Claude driver (issue #66) adds these rules to section 2.2:

- **Launch files.** For each process the driver makes a new directory `claude-<uuid>` with mode 0700 in `scratch_dir` (`process::platform::create_private_dir`). It writes the MCP configuration file and the instruction text in it, each with mode 0600 from the moment it exists (`process::platform::write_private_file`, `O_CREAT | O_EXCL`). The instruction text goes in `--append-system-prompt-file`, so that no argument holds it. The directory is removed when the process exits, at `shutdown` and at the drop of the driver. Before its first process, a driver removes each `claude-*` directory in its `scratch_dir`: an earlier core that crashed left it. `--append-system-prompt-file` is in `undeclared_flags`: `--help` of 2.1.335 names it only in the text of `--bare`.
- **`--system-prompt-snapshot off` on each start and each resume.** With the default `on`, the CLI records the system prompt at the first request of a session and ignores a changed card on `--resume` until a compaction (`docs/drivers.md`, "Live check of `--system-prompt-snapshot` through the driver", #196). The flag is in `FLAGS` and thus in `required_flags`.
- **IDs for the CLI are UUIDv4**, as in each spike: the session ID and the `uuid` of each user message. The driver maps the `uuid` of a message back to the `InputId` of the supervisor in `TurnCompleted.inputs`. UUIDv7 is not tested (#76).
- **Start checks, in this order.** `initialize`: the route (`account`), then the model list, then the model and the effort of `LaunchConfig` against the list (`InvalidConfig`; with no model, the effort must be a level of the default row). `mcp_status`: no other server (`McpIsolation`), then the bus `connected` (`BusConnection`). While the bus is `pending`, the driver asks again for at most `Limits::bus_connect`. Then `SessionReady`.
- **One deadline for `start` and `resume`** (`Limits::open`, 40 s). Each step waits at most its own limit and at most to the deadline. A wait that ends while the bus is `pending` is `StartCheck::BusConnection`, not `Timeout`. Each wait of the start, also the wait for the cause of a broken pipe, ends at the deadline. A failed start then stops the process in at most `Limits::stop_limit` (8 s), and the tasks get 1 s together. The whole call thus ends in at most about 49 s, before the limit of the supervisor (60 s), and the specific error reaches the supervisor.
- **A failed `start` or `resume`** sends no event (also no `Exited`), stops the process, removes the launch files and closes the driver: each later call but `shutdown` returns `NoSession`. A resume that exits with `No conversation found with session ID` on stderr is `UnknownSession`. A non-UUID ID for `resume` is `UnknownSession` with no process. A failed check of a `system/init` before `SessionReady` is `Protocol` with the reason.
- **The end of a process** is its exit status from the process task, not the end of stdout: a process that the CLI started can keep a copy of stdout or stderr. At the exit, the reader reads the lines that stay in stdout for at most `Limits::exit_drain` (1 s), and then gives each of them to the parser and to the supervisor. The limit counts only the reading, never the wait for room in the event channel, so a slow supervisor loses no line. stderr gets the same drain from the exit. A running turn then gives `Error`, `TurnCompleted { Failed }` with the input of the turn, and `Exited`. An exit with no turn and a stderr line gives `Error`, then `Exited`.
- **A silent turn (PRD 8.6).** A running turn with no event for `Limits::silence_warning` (30 min) gets one warning: `Error { kind: Other, recoverable: true }` (section 7: "No change, shown as activity"). The driver does not stop the turn. The warning comes again only after a new event and a new silence. A turn with a permission request that waits (`can_use_tool`, M3) gets no warning. Each other request of the CLI keeps the warning: M1 answers none, and the user must see the wait.
- **A lost line (PR #91, #140, #170).** A stdout line of a running turn is lost when the reader cut it at `MAX_LINE_BYTES`, it is not UTF-8, or the parser refused it as a whole (not JSON, not a JSON object, too long, or more than `MAX_LINE_VALUES` values).
  - The start of a long line. Of a line over `MAX_LINE_BYTES` the reader keeps only the first `LOST_LINE_PREFIX_BYTES` (8 KiB), reads the rest to the line end, and drops it. For such a line, and for a line with too many values, `StreamParser::on_lost_line` reads the top-level `type`, `subtype`, `terminal_reason` and `is_error` of the start with a bounded scan (`parser::scan_lost_prefix`). The scan reads only whole values, keeps no other value, and no log line holds a value of the line.
    - A type that gives events (`assistant`, `user`, `stream_event`) is not the end of the turn. Its events are lost, but it shows that the turn runs, as its readable form does (`Parsed::LostEvents`): it disarms the timer of an earlier lost line and ends the silence of PRD 8.6.
    - Another known type that is not `result` (`system`, `control_response`, `control_request`, `rate_limit_event`, `command_lifecycle`) arms no timer and disarms none. M3 must revisit a lost `control_request` (a `can_use_tool` request that no answer reaches).
    - A `result` is a start with the top-level `type` `result`, or with no `type` and a top-level `terminal_reason`. The CLI writes `type` after the long `result` text, and only a `result` line has a top-level `terminal_reason` (`docs/drivers.md`, "The order of the fields of a `result` line"). A `result` whose start holds each field of the order of PRD 6.1 ends the turn with that stop reason, as a readable `result` does, with no `Usage`; a failed one gets an `Error` with no text of the line. A test replays each recorded `result` line with a long text: each line in the field order of the CLI ends the turn with the stop reason of its readable form.
    - Each other line is `Parsed::Lost`: a line that is not UTF-8, not JSON or not an object, a start with no `type` and no `terminal_reason`, an unknown type, a `result` whose start does not hold `terminal_reason` (and `is_error` when the reason is not an interrupt; for example the sorted recording of #3, which has `terminal_reason` after the text), a key that comes two times, or the key `local_command` (a slash command reply is never a lost line in M1). Such a line takes the timer and the resume below.
  - The timer: a `Parsed::Lost` line can be the `result`, so it arms `Limits::lost_line`. A later line of the turn that gives an event or a request shows that the lost line was not the `result`, and disarms it. A `command_lifecycle` or `control_response` line can come after a lost `result`, so it does not disarm it. When the CLI gives no stdout line for `Limits::lost_line` (5 min) while it is armed, the driver sends `Error { kind: OutputLost, recoverable: false }` and stops the process, which gives `TurnCompleted { Failed }` and `Exited`. The supervisor resumes the session (`--resume`, the context stays) and sends the messages again with the note of PRD 7.4 (section 2.2, "A lost output"). This counts one attempt.
  - No other limit. A turn whose later lines disarmed the timer is alive, also when a background task of the CLI prints them after a lost `result`: it gets only the warning of PRD 8.6, as each other turn. The 60-minute stop of #140 (`Limits::lost_line_cap`) is removed (#170, decision of the owner on 2026-12-08).
- **Checks of each `system/init`.** The driver checks each init when it comes: the session ID, the route signal, and the MCP servers. One rule reads the lists of MCP servers of the start check (`mcp_status`) and of each init (`protocol::read_mcp_servers`, then `parser::split_mcp_servers`): each entry must have a `name` and a `status` that are strings, and one entry that cannot be read makes the whole list unreadable. The check fails for an unreadable list, for a server other than the bus, and for a list with no bus. A failed check gives `Error` and a stop of the process. The turn ends at its `result` or at the exit. A turn whose check failed, or that had no readable init (the CLI sends one at the start of each turn), ends `TurnCompleted { Failed }`, also when its `result` says `Completed`. Its deliveries thus do not count as done. The order of the lines does not matter: an init that comes after an event of the turn still counts. A turn that the parser starts (a turn that the CLI started by itself, issue #195, or a steered input, M3) needs its own init.
- **A turn that the CLI starts by itself (issue #195; recording `turn-control/cli-turn`).** When a background task of the agent ends, Claude Code 2.1.335 starts a turn with no user message: `system/task_updated`, `system/task_notification`, `system/background_tasks_changed`, then `system/init` ... `result`, with no `command_lifecycle` line. The parser starts a turn with no input at each `system/init` that comes with no running turn: with a steered input that waits, that input's turn (M3, fixture `steer-text`); with a slash command of the driver that waits for its `result` (`StreamParser::on_command`, M3: `/compact`), no turn; else a turn of the CLI, also while a written prompt waits for its `started` line (issue #201, below). The driver gives the new turn the facts of a turn (the silence timer, the lost-line timer, its own init check) and sends `TurnStarted`; the `result` ends it with `TurnCompleted { inputs: [] }`, and an exit ends it `Failed`. A turn before `SessionReady` is not expected: the start fails (`Protocol`), and no event goes out. A `prompt` while the turn runs writes nothing to stdin, sends the outbox (with the `TurnStarted` of the turn) to the channel, and then returns `TurnRunning` (section 2.2).
- **The turn of a prompt starts at its `started` line (issue #201; recording `turn-control/prompt-race`).** The CLI can start a turn of its own in the moment when `prompt` writes an input. The recording shows the order: `command_lifecycle queued` of the input, then the `system/init` of the turn of the CLI, its `result` with no `user_message_uuids`, then `command_lifecycle started` of the input, the `system/init` of its turn, and its `result` with the `uuid` of the input. Each recording of a message with a `uuid` has `queued`, `started`, then the init of the turn of that message. So:
  - `prompt` writes the input and returns the turn ID, but the turn does not start at the write, and no `TurnStarted` goes out. The input is a "written prompt" (`StreamParser::written_prompt`). Its silence of PRD 8.6 counts from the write. Its warning reaches the user as a warning on the member (`Effect::MemberWarning`, section 4.2).
  - At the `started` line of the input, with no running turn, the parser starts the turn with the ID that `prompt` returned, and the driver sends its `TurnStarted`. The CLI does no work on the input before that line, so the rule of section 2.2 ("`TurnStarted` before the agent can work on the input") holds.
  - A `system/init` with no running turn before that line is a turn of the CLI (the rule above), and the input waits. The supervisor takes that turn as a turn of the CLI (section 4.2): by `MarkCliTurn` when its `TurnStarted` came during the call, or as a `TurnStarted` with another ID after `Ok`.
  - When the CLI takes the input into the turn of the CLI (`started` while that turn runs, or the `uuid` in `user_message_uuids` of its `result`), that turn lists the input in its `TurnCompleted`, and the turn of the returned ID never starts. The supervisor finishes the input with that turn (section 4.2). This order is not recorded; it is the steer at a tool boundary of `docs/drivers.md`, "Steer".
  - An exit ends the running turn `Failed` with its inputs. A written prompt that did not start gets no event: the supervisor returns it with no attempt counted.
  - A `system/init` that does not list the capability `msg_lifecycle_v1` (no CLI that the app tests) starts the turn of a written prompt, as before #201. With such a CLI the race above stays: the parser cannot tell the two turns apart.
  - **Open point: a queued input at a resume.** The CLI holds a written input (`queued`) before its `started` line, so the input can be in the CLI process when the process exits. No recording shows if `--resume` runs or keeps such an input. If it does, the result is a duplicate, not a loss: the resumed CLI runs the input as a turn of the CLI (the rules of #195), and the supervisor sends the message again. A follow-up issue holds the live check.
  - **Open point: a message that makes the CLI exit before `started`.** Such an exit counts no attempt, because the turn of the input did not begin (section 4.2, "Automatic restarts"). The delivery thus never reaches `failed`. Each exit uses one automatic restart, so the member goes to `error` (`ProcessExited`) after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts with no progress; the message stays `pending` and comes again after the `Retry` of the user.
- **`list_models` with no session** starts a short process with no session flag, sends only `initialize`, and stops it. After a start it returns the list of the `initialize` reply.
- **No turn input starts with `/`** (`DriverError::Protocol`): the CLI runs such an input as a slash command.
- **`prompt` for a process that is going away (#153).** After the driver asked the process to stop (a failed check, a turn with no readable init, a lost-line timer, a broken stdin, a stdin write that ran out of time), after stdout ended, or after the process exited, `prompt` returns `DriverError::Exited`. It sends no `TurnStarted` and writes nothing to stdin, so no CLI gets the input, and the supervisor returns it with no attempt counted (#150, #151).
- **A broken stdin at a prompt.** When the stdin write of a prompt fails, the CLI did not get the whole line: the line and its line end go in one write, and a broken pipe means that no process can read what is in the pipe. The driver asks for a stop, waits for the exit for at most `exit_wait` + `stop_limit` (13 s), and returns `DriverError::Exited` with the exit code (also when no exit comes in that time). No `TurnStarted` went out (the turn starts at the `started` line, which the CLI cannot send for a line that it did not get), so no attempt counts (issue #201). A write that runs out of time (`Limits::write`) stays `DriverError::Timeout`: the writer task still holds the line, and the CLI can still read it.
- **The time bound of `prompt`.** At most `Limits::write` (10 s), then `exit_wait` + `stop_limit` (13 s): 23 s. A refused prompt also flushes the outbox (the `TurnStarted` of a turn of the CLI), which the actor drains while the call is pending. This is below `Limits::prompt` of the supervisor (30 s). A change of these limits must keep that order: an actor that drops the call poisons the driver (section 4.2).

## 6. Environment and CLI discovery (`cli_env/`)

One module gives each agent process its environment and its executable. It holds the results of #32 and #33 (`docs/drivers.md`, "What the product must do").

```rust
/// The environment of agent processes. `Debug` prints only the count of variables.
pub struct AgentEnv { /* BTreeMap<OsString, OsString> */ }
impl AgentEnv {
    pub fn from_vars(vars: BTreeMap<OsString, OsString>) -> Self;   // tests; the core uses build_agent_env
    pub fn get(&self, name: &str) -> Option<&OsStr>;
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}

pub struct ProbeReport { pub shell: PathBuf, pub count: usize, pub elapsed: Duration }
pub enum ProbeError { Timeout, Spawn(String), NoMarkers, NoShell, Disabled }
/// `1`: the probe refuses a probe that lacks a `HOME` or a `ZDOTDIR` of its own (`Disabled`), as in a test build.
pub const NO_LOGIN_SHELL_VAR: &str = "AICHATROOMS_NO_LOGIN_SHELL";               // probe.rs

/// Runs `<shell> -l -i -c "/bin/sh -c 'printf %s <m>; /usr/bin/env -0 && printf %s <m>'"` in a new session.
pub async fn probe_login_shell(limit: Duration)
    -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError>;       // probe.rs
/// The same with given inputs, so that a test changes no variable of its own process.
pub async fn probe_login_shell_with(options: &ProbeOptions)
    -> Result<(BTreeMap<OsString, OsString>, ProbeReport), ProbeError>;       // probe.rs
pub struct ProbeOptions {
    pub limit: Duration,
    pub shell_var: Option<OsString>,              // SHELL; None: platform::account_shell()
    pub shell_env: Vec<(OsString, OsString)>,     // for the probe shell only (HOME, ZDOTDIR)
}
impl ProbeOptions { pub fn from_app_env(limit: Duration) -> Self; }
pub const PROBE_LIMIT: Duration = Duration::from_secs(10);

/// `base` is the probe result, or the environment of the app when the probe failed.
pub fn build_agent_env(base: BTreeMap<OsString, OsString>, route_variables: &[&str],
                       shell: Option<&Path>) -> AgentEnv;                    // build.rs

pub enum FoundBy { Override, Setting, Path, Fallback }
pub struct Discovered { pub path: PathBuf, pub found_by: FoundBy }
pub enum DiscoverError { ConfiguredPathMissing(PathBuf), NotFound }
pub fn discover(executable_name: &str, override_path: Option<&Path>, setting: Option<&Path>,
                path_var: Option<&OsStr>, home: &Path) -> Result<Discovered, DiscoverError>; // discover.rs

/// The flags of `required` that `help_text` does not declare, without `undeclared`.
pub fn missing_flags(help_text: &str, required: &[&str], undeclared: &[&str]) -> Vec<String>; // help.rs

pub struct ProviderService { /* factories, AgentEnv, statuses */ }                   // service.rs
impl ProviderService {
    /// Runs the probe of `options`, builds the environment, and does the first
    /// `refresh`. There is no `start` with default options (review of PR #85).
    /// Each CLI run of a refresh starts through `spawner` (issue #141).
    pub async fn start_with(factories: Vec<Arc<dyn DriverFactory>>, store: Store,
                            events: Arc<dyn EventSink>, spawner: Arc<dyn ProcessSpawner>,
                            options: ProviderOptions) -> Arc<Self>;
    pub async fn refresh(&self) -> Vec<ProviderStatus>;
    pub fn statuses(&self) -> Vec<ProviderStatus>;
    pub fn env(&self) -> Arc<AgentEnv>;
    /// Fails unless the provider is installed, has each flag, and is on the subscription login.
    pub async fn ready(&self, provider: &ProviderId) -> Result<ReadyProvider, ProviderError>;
}
pub struct ReadyProvider { pub factory: Arc<dyn DriverFactory>, pub executable: PathBuf }
pub enum ProviderError {
    UnknownProvider(ProviderId), NotFound { provider: ProviderId },
    ConfiguredPathMissing { provider: ProviderId, path: PathBuf },
    MissingFlags { provider: ProviderId, flags: Vec<String> },
    LoginNeeded { provider: ProviderId, login_command: String },
    NoSubscription { provider: ProviderId, credential: CredentialState },   // M1 interim rule
}
impl ProviderError { pub fn member_error_kind(&self) -> MemberErrorKind; }   // section 7

pub enum Probe { LoginShell(ProbeOptions), Given(BTreeMap<OsString, OsString>) }
pub struct ProviderOptions {
    pub probe: Probe,
    /// The CLI path of a provider. It has the place of the override variable.
    pub cli_paths: BTreeMap<ProviderId, PathBuf>,
    /// false: do not run a CLI of `cli_paths` (no --version, no --help, no path
    /// check). The credential state still comes from the factory.
    pub check_cli: bool,
}
// No `Default`: each caller says where the environment comes from.
impl ProviderOptions {
    /// The app: LoginShell(from_app_env(PROBE_LIMIT)), no paths, checks. Only lib.rs calls it.
    pub fn login_shell() -> Self;
    /// Tests: a given environment, and FakeProvider paths that are not run.
    pub fn for_fake_providers(env: BTreeMap<OsString, OsString>, providers: &[ProviderId]) -> Self;
}
```

Rules:

- **Probe.** One time at startup, with a limit of 10 s. The login shell runs one command, `/bin/sh -c 'printf %s <m>; /usr/bin/env -0 && printf %s <m>'`: a shell hook that prints before each command (a `DEBUG` trap) then prints only before the opening marker, and the closing marker comes only when `env` succeeded (an environment too large for `exec` gives `E2BIG`). Read only the bytes between the markers. The closing marker counts only directly after a NUL. An empty environment is a failure (`NoMarkers`). Stop at the closing marker, not at end of file. The limit holds also for a shell that prints with no end: the probe checks the deadline before each read, searches each byte one time, and keeps no text before the opening marker. An environment larger than 8 MiB is `NoMarkers`. The shell starts through the watched launcher (below). When the shell exits and another process keeps the output open, the probe waits 500 ms, not the full limit (`NoMarkers`). It checks the shell each 100 ms, also while output keeps coming. On a failure, stop the shell, its process group and its descendants with the stop procedure of section 4.5 (`stop_tree`, no graceful step), after the identity check of the shell. Then signal the group through the handle that is not reaped until it is empty (when the shell already exited, it is a zombie, which `stop_tree` cannot find), then close the watch pipe: the watcher, if it still lives, kills the rest of the group. See `Watched::stop` below. On success, do not stop the group: give the shell 2 s to exit, then kill only the shell, and read and drop the rest of the output, so that a daemon of an rc file that writes to its stdout later gets no `SIGPIPE`. When `SHELL` is not set, use the shell of the account (`getpwuid`), not `/bin/sh`. If the probe fails, use the environment of the app and set `ProviderStatus.probe_failed`. The warn log line of a failure holds the pid of the shell, how long the debounced checks found it gone before the stop (`gone_for_ms`), one check directly before the stop (`gone_sample_at_stop`), the exit status that the `wait` after the stop gave (for example `signal 9`), and the count of bytes read. A shell path that is not an executable file is `Spawn`, with no process started.
- **Build.** In this order: take the probe result. Remove `_`, `SHLVL`, `PWD` and `OLDPWD`. Remove each route variable of each `ProviderDescriptor`. Set `SHELL` if it is absent. The removal comes after the probe, because an rc file can put a key back. Do not remove `CODEX_HOME` and `CLAUDE_CONFIG_DIR`.
- **One environment for all agents.** In M1 the route variables of all providers are removed from it.
- **Discovery order.** (1) The environment variable `AICHATROOMS_CLI_<EXECUTABLE NAME IN UPPER CASE>`, in which each character that is not an ASCII letter or digit becomes `_` (`aichatrooms-fake-cli` gives `AICHATROOMS_CLI_AICHATROOMS_FAKE_CLI`). The core reads it from the agent environment: the probe shell inherits the environment of the app, so a variable of the app or of an rc file counts. A path of `ProviderOptions.cli_paths` takes the place of this variable. (2) The setting `cli.path.<provider id>` in `app_meta`. M1 has no UI for it. The core reads it only when (1) is not set. A store error counts as no setting and is logged. (3) The `PATH` of the probe. (4) `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`. A path from (1) or (2) that starts with `~/` is relative to `HOME`. A path from (1) or (2) that does not exist, or that is not absolute, is `ConfiguredPathMissing`. It is not a fall-through. A directory and a file that this user cannot execute (`access` with `X_OK`) are not hits. A relative entry of `PATH` is skipped. The core starts each CLI by its full path.
- **CLI runs.** The core runs `version_args` and `help_args` with exactly the agent environment, in `/`, with a limit of 10 s each. Each run is a recorded child of the `ProcessSpawner` of the core (issue #141): a new process group, a `child_processes` row with the owner `provider:<provider id>`, an entry of the watchdog, and the startup sweep. The core closes its stdin at once, so a CLI that reads stdin gets end of file. It keeps at most 1 MiB of stdout and of stderr. When the CLI exits, `ChildControl::wait` stops its group and its recorded descendants before the reap (I1): a helper in its group dies, and the output closes. A CLI run has no daemon to keep (owner decision, #141). When the CLI prints more, does not exit in time, or exits while a process outside its group keeps its output open (500 ms after the exit), the run fails, and `ChildControl::stop` with a zero grace stops the CLI (`SIGTERM` to the leader, then `SIGKILL` to the group with no wait). A process in another session that the CLI started and that is not recorded stays (the recorder reads the descendants each 2 s). The version is the first line of the output that is not empty. When the version run fails, or the descriptor has no `version_args`, the version is empty and the provider can still be usable.
- **Watched launcher.** The probe shell starts through `Launcher::new(program)` (`process/launcher.rs`, issue #141), in a new session. The launcher has no method that changes the group, the session or stdin, so no caller can start it in the group of the core. (Until the follow-up of #141, the CLI runs used it too, in a new process group.) It runs `/bin/sh -c '<script>' sh <program> <args>` with stdin a pipe from the core. The script: (1) `unset -f read kill` (bash, which is `/bin/sh` on macOS, imports exported functions, and `unset` is a special builtin); (2) it waits for the line `go <its pid>`; (3) a watcher in the background keeps the pipe; (4) it runs the program with `exec` and stdin from `/dev/null`. The core reads the identity of the parked launcher (it tries `platform::facts` again for up to 2 s, because a process inside `execve` has no facts for a moment) and sends `go` only when the launcher leads its own group and that group is not the group of the core. With no valid `go` line the launcher exits with code 125 and starts nothing. The identity is thus always the identity of the program after its `exec`. A check that the program is gone counts only when it stays gone for 500 ms (a program that runs `exec` again has no facts for a moment). When the core writes a second line, the watcher exits. When the core dies, the pipe gives end of file, and the watcher kills its own process group (`docs/drivers.md`, "Process cleanup details (#18)": the pipe needs no pid). The core writes the line after a probe that succeeded. A job of an interactive shell that has a group of its own is not in the group. The stop of a launched program (`Watched::stop`) runs `stop_tree`, sends `SIGKILL` through the handle, waits (at most 1 s) until the program does not run any more, then signals the group through the handle that is not reaped until the group is empty (at most 200 ms, I2), then closes the watch pipe, then reaps the program. The wait and the repeat are the same helper as in `ChildControl` (`process/group.rs`, I1): one group signal with no wait and no repeat left a member that forked during the stop alive in about 1 of 10 stops (review round 1 of #152). Tests: `a_stop_while_the_program_forks_leaves_no_process_in_its_group`, `a_stop_kills_a_group_job_also_when_the_watcher_is_gone`. Decision of the owner (issue #141, option (b)): the probe shell is not a recorded child. It is not started through `ProcessSpawner` and has no `child_processes` row, because the end of a recorded child stops its recorded descendants and, before the reap, its group (I1), and the probe must keep each daemon of an rc file after a success (`ssh-agent`, `gpg-agent`, a tmux server; the environment of the agents can refer to it, for example `SSH_AUTH_SOCK`). The watcher (core death) and the stop above (each failure) cover the probe instead. The CLI version and help runs of a refresh have no daemon to keep: they are recorded children through `ProcessSpawner` ("CLI runs" above).
- **What "a daemon of an rc file stays" means for the user.** A process that an rc file starts (for example `ssh-agent`, `gpg-agent` or a tmux server) continues after the probe and after the app quits, in a session with no terminal. When the rc file does not reuse a running one, each start of the app adds one, as each new terminal does. The core keeps them because the environment of the agents can refer to such a process (for example `SSH_AUTH_SOCK`).
- **Flag check.** Run the CLI with `help_args`. Each flag of `required_flags` must be in the output (stdout and stderr), except those in `undeclared_flags`. A flag counts only as a whole word: `--foo-bar` does not declare `--foo`. A missing flag makes the provider not usable. A descriptor with no flag to check skips the run. When the help run fails, or the descriptor has flags to check and no `help_args`, each flag to check is missing (the check fails closed).
- **Credential state.** `DriverFactory::credential_state`, with the agent environment and the full path, with a limit of 10 s. A check that does not answer in time is `Unknown`. A provider that is not found gets `Unknown` with no check. `ready` returns the provider only for `Subscription` (interim rule, section 2.2). `ready` runs the credential check again at each call, so that Retry after a login works with no refresh. When the state changed, `ready` updates the status and sends `UiEvent::ProvidersChanged`.
- **Test seams.** A test never changes the environment of its own process (`std::env::set_var` is `unsafe`). It gives `ProbeOptions` to the probe and `ProviderOptions` to the service. With `check_cli: false` a test runs no child process, so it can use `tokio::time::pause`. Code outside `cli_env/` and outside tests never uses the names `for_fake_providers` or `check_cli` (`tests/architecture.rs`).
- **No login shell by default (review of PR #85, issue #139).** `ProviderOptions` has no `Default`, and `ProviderService` has no `start` with default options. Only the entry point of the app (`setup` in `lib.rs`) calls `ProviderOptions::login_shell()`; `Core::start`, `state::start` and `state::start_in` take the options. The guard: in a test build of the library, and with `AICHATROOMS_NO_LOGIN_SHELL=1`, the probe refuses a probe whose `shell_env` lacks a `HOME` or a `ZDOTDIR` of its own (`ProbeError::Disabled`; zsh reads an inherited `ZDOTDIR` also with another `HOME`). "Of its own" means given, not empty, and not the `HOME` or `ZDOTDIR` that the test process inherited. A test build also removes `ENV` and `BASH_ENV` from the probe shell unless the options give them. A test build is `cfg(test)` (unit tests), or the feature `no-login-shell`, which the self dev-dependency of `Cargo.toml` turns on for integration tests and doctests, also through a direct `cargo test`, `cargo test --test <name>` or an IDE runner. `cargo run`, `cargo build`, `tauri dev` and the bundle do not get the feature, and `tests/no_login_shell.rs` checks both. The variable is a second guard: the `test:rust` script of `package.json`, `scripts/check.mjs` (for each step) and the CI workflow set it. One effect of the feature: after `cargo test` or `cargo build --all-targets`, the file `target/debug/ai-chatrooms` is the build with the feature, because Cargo builds the binary for the integration tests with the features of the tests and copies it there. `cargo run`, `tauri dev` and the bundle build it again with no feature. A direct start of that file runs with the probe refused (`probe_failed`). A crate that depends on this crate does not get the feature in its tests, because the dev-dependencies of a dependency are not used. Rule 5 of `tests/architecture.rs` is a second line, not the guard. It reads `src/` and `tests/` with its subdirectories. Outside `cli_env/` no code names `LoginShell`, `ProbeOptions` or `probe_login_shell_with`, only the one `fn setup` of `lib.rs` calls `ProviderOptions::login_shell()`, a rename in a `use` of `cli_env/` is a hit, and in `src/` outside `cli_env/` each word of the login shell in a comment, a doc comment of any form or a string literal is a hit, and so is a `doc` attribute that includes a file. In `cli_env/`, where the docs name these items, the check of doctests is best effort (fences, indented blocks, `/** */` comments and `doc` attributes): the feature is the guard of each doctest.
- **Never log** a value of the environment. Log the shell, the count and the time.
- **Working directory.** The app runs in `/` when Finder starts it. Each path in the core is absolute, and each child gets an explicit `cwd`.

## 7. Error model

| Layer | Type | Recoverable | Who handles it |
| --- | --- | --- | --- |
| Store | `StoreError` (`Database`, `NotFound`, `Conflict`, `HubWriterTaken`, `Corrupt`) | No. The caller gets it. | The hub answers its command with `HubError::Store`. The message is not committed, and `seq` does not move. |
| Hub | `HubError` | Yes, by the sender | The bus makes a tool error. A command makes a `CommandError`. |
| Driver call | `DriverError` | See the table below | The member actor |
| Driver stream | `DriverEvent::Error`, `DriverEvent::Exited` | See the table below | The member actor |
| Process | `ProcessError` (`Spawn`, `Io`, `WorkingDirectory`) | No | The driver returns `DriverError::Process`. The launch step of the supervisor returns `WorkingDirectory` |
| Environment | `ProbeError`, `DiscoverError`, `ProviderError` | Yes: the app runs, the provider is not usable | `ProviderStatus`, shown in the UI |
| Bus | `ToolError` to the agent. `404` for a bad token. | Yes, by the agent | The agent |
| UI boundary | `CommandError { kind, message }` | By `kind` | The UI |

From a driver error to a member state (PRD 8.1, 8.6):

| What occurs | Member status | Deliveries of the turn | What comes next |
| --- | --- | --- | --- |
| `ProviderService::ready` fails | `error`: `ProviderNotFound`, `LoginNeeded` or `StartCheckFailed` (missing flag) | Stay `pending` | The user corrects it and clicks Retry |
| `start` or `resume` returns `LoginNeeded`, or `Error { kind: LoginNeeded }` arrives | `error`: `LoginNeeded`, with the login command | `pending`, no attempt counted | Retry runs the credential check again |
| `start` or `resume` returns `StartCheck` | `error`: `StartCheckFailed` | Stay `pending` | Retry |
| The launch step finds that the working directory cannot be used (#471): it does not exist, it is not a folder, or the app has no permission to open it (`process::check_working_directory`, before the driver). The OS gives the same error for a missing working directory as for a missing program, so the check comes first. The text names the folder, with the home directory as `~`: "the working directory <folder> does not exist", "the working directory <folder> is not a folder", "cannot open the working directory <folder>: no permission". A member with a worktree does not get here for a deleted worktree: the worktree step makes it again first (`docs/design-m2.md`, section 9) | `error`: `WorkingDirectoryFailed`. A definite error: no automatic restart, also in an automatic restart | Stay `pending` | The user makes the folder again or gives the app access, and clicks Retry, or removes the agent |
| `resume` returns `UnknownSession` | `starting` | Stay `pending` | The actor ends the session row and calls `start` |
| `Exited` while the member is not stopping | `starting` | `pending`, one attempt counted when the turn began, else no attempt | One automatic resume. If it fails: `error`: `ProcessExited`, Retry. |
| `TurnCompleted { Failed }` | `idle` | `pending`, one attempt counted. `failed` at the third. | The actor claims again |
| `Error { recoverable: true }` | No change | No change | Shown as activity |
| `Error { recoverable: false }`, kind `Other` | No change | No change | The driver then sends `TurnCompleted { Failed }` or `Exited` |
| `Error { kind: OutputLost }` (issue #170) | No change | No change; the messages of the turn get the note at their next turn | The driver stops its process: `TurnCompleted { Failed }` (one attempt counted), then `Exited` (one automatic resume) |
| `prompt` returns `TurnRunning` | `starting` | `pending`, no attempt counted | One automatic restart (issue #161). While an automatic restart runs, or after `MAX_RESTARTS_WITHOUT_PROGRESS` restarts with no progress: `error`: `Other` ("The agent stayed busy with an earlier turn ..."), Retry. |
| `prompt` returns another error | `error`: `Other` | `pending`, one attempt counted | Retry |
| `Unsupported`, `InvalidConfig` | `error`: `Other` | Stay `pending` | The user changes the agent. M1: make a new room. |

What the UI shows: the member card shows the state. In `error` it shows `MemberError.message` and a Retry button. For `LoginNeeded` it shows the login command of the provider. A message with a `failed` delivery shows "not delivered" in the timeline. A rejected command shows its `message` near the control that sent it. The UI decides on `kind`, never on the message text.

`error.rs` gets these `ErrorKind` values for `CommandError`: `startup`, `database`, `io`, `internal` (scaffold), and `invalid` (a `HubError` that the user can correct), `not_found`, `unavailable` (an actor stopped).

Rules of the commands (`commands/support.rs`):

- A command that arrives while the core starts waits for the startup. After a failed startup it rejects with `startup` and the reason, and the log gets a warning. Each command, also `app_info`, uses the same map (`ready`, `core_error`).
- A database error of a store read (`StoreError::Database`, `StoreError::Corrupt`) rejects with `database` and a fixed text. The SQLite text can name a file, a table or a column, so only the log gets it. `HubError::Store` keeps its general text (section 5.3).
- After `Store::close` (the exit of the app) a store read, `app_info` and a hub command that reaches the closed store reject with `unavailable` and the text "the core is stopping". A stopped hub or supervisor also gives `unavailable`, with the text of its error.
- The text of a `HubError` and of a `SupervisorError` goes to the UI as it is. A command logs an `invalid` or `not_found` rejection at debug level, and each other rejection as a warning. No log line holds a message body.

## 8. UI boundary

**One source of truth: the Rust types.** `ts-rs` generates each TypeScript type into `src/bindings/`, as the scaffold does. Each type has `#[cfg_attr(test, derive(ts_rs::TS), ts(export))]` and a name that is unique in the crate. `pnpm --dir <worktree> bindings` writes the files. CI fails when the committed files differ from the Rust types (`AGENTS.md`, "Generated files"). Each type below has `#[serde(rename_all = "camelCase")]`. An enum value is snake_case text. An integer is a `number`.

### 8.1 Payload types (`model/view.rs`)

```ts
type RoomSummary = { id: string; name: string; brief: string; repoPath: string | null;
                     state: RoomState; lastSeq: number; createdAt: number };
type MemberView  = { id: string; roomId: string; name: string; kind: MemberKind; role: string;
                     provider: string | null; model: string | null; effort: Effort | null;
                     permissionPreset: PermissionPreset | null;
                     state: MemberState; error: MemberError | null; route: Route | null;
                     pendingDeliveries: number;
                     removed: boolean };                         // the member left the room; M1 removes none
type MemberError = { kind: MemberErrorKind; message: string };
type MessageView = { roomId: string; seq: number; from: string; to: string[];  // member ids
                     kind: MessageKind; body: string; replyTo: number | null; depth: number;
                     urgent: boolean; routingState: RoutingState;
                     failedFor: string[];                                        // member ids
                     createdAt: number };
type RoomSnapshot = { room: RoomSummary; members: MemberView[] };

type NewRoom  = { name: string; brief: string; repoPath: string; agents: NewAgent[] };
type NewAgent = { name: string; role: string; provider: string;
                  model: string | null; effort: Effort | null; prompt: string };
type MessageDraft = { to: string[]; body: string; kind: MessageKind | null; replyTo: number | null };
type PostReceipt  = { seq: number; deliveredTo: string[];                       // member names
                      toHuman: boolean };                                         // `to` names the human

type ActivityEvent = { roomId: string; memberId: string; turnId: string | null;
                       kind: ActivityKind;   // "turn_started" | "text" | "tool_call" | "tool_result" | "turn_completed" | "error" | "plan" (#459, issue 5) | "thinking" (#490)
                       text: string | null; tool: string | null; ok: boolean | null;
                       stop: StopReason | null;
                       whole: boolean;       // #493: `text` is the open part from its start; replace, do not append
                       skipped?: number };   // #493: with `whole`, the count of the first characters that are not in `text` (at most 256 KiB are sent)

type ProviderStatus = { id: string; displayName: string;
                        install: ProviderInstall;  // { state: "installed"; path: string; version: string }
                                                   // | { state: "not_found" }
                                                   // | { state: "configured_path_missing"; path: string }
                        missingFlags: string[]; credential: CredentialState;
                        loginCommand: string; probeFailed: boolean; usable: boolean };
```

`MessageDraft.to` holds member names. `all` means each agent. The Rust `MessageDraft` is also the input of the bus tool `send`: the bus makes it from the snake_case tool arguments of section 5.2. Each ID type is exported as a `string` alias (`RoomId`, `MemberId`, `TurnId`, `ProviderId`). `RoomSummary::from_room`, `MemberView::from_member(member, pending)` and `MessageView::from_message(message, failed_for)` map a row to its view, so that the hub and the commands make the same view.

### 8.2 Commands and events

| Command | Arguments | Returns |
| --- | --- | --- |
| `app_info` | none | `AppInfo` |
| `list_providers` | `{ refresh: boolean }` | `ProviderStatus[]` |
| `list_rooms` | none | `RoomSummary[]` |
| `create_room` | `{ spec: NewRoom }` | `RoomSnapshot` |
| `get_room` | `{ roomId: string }` | `RoomSnapshot` |
| `read_messages` | `{ roomId: string; afterSeq: number \| null; limit: number \| null }` | `MessageView[]` |
| `post_message` | `{ roomId: string; draft: MessageDraft }` | `PostReceipt` |
| `retry_member` | `{ memberId: string }` | `null` |

Each command waits for the core and calls a plain function `<name>_with(core: &Core, ..)` with the same result, for example `create_room_with(&core, spec)`. A test with no Tauri runtime calls that function. Each command rejects with `CommandError`. `create_room` makes the room in the state `running`, with one human member named `human` and the agents, and the supervisor starts them. In M1 each agent works in `repoPath`: M1 has no worktrees. `read_messages` returns at most 200 messages: `limit: null` and a limit above 200 give 200.

- `get_room` and `read_messages` reject an unknown room with `not_found` (the text of `HubError::RoomNotFound`). `read_messages` does not return an empty list for it.
- `get_room` returns each member of the room in the order in which they joined, also a removed member (`removed: true`), so that the UI can show the name of each sender. It reads the room, the members and the pending counts in one read transaction (`Store::room_snapshot`), so the snapshot is one point in time.
- `post_message` sends `PostOrigin::Human { room }`. No argument names the sender.
- `list_providers` with `refresh: false` returns `ProviderService::statuses` and runs nothing.

| Event | Payload | Sent when |
| --- | --- | --- |
| `core://ready` | `AppInfo` | The startup is complete |
| `core://resync` | `CoreResync` (`{ lost: number }`) | The sink lost one or more state events (see below). It comes after each older event that the sink kept. |
| `room://changed` | `RoomSummary` | A room is made or its state changes |
| `member://changed` | `MemberView` | The status or the pending count of a member changes. The payload is the full view. |
| `message://appended` | `MessageView` | A message is committed, and again when one of its deliveries fails |
| `member://activity` | `ActivityEvent` | A driver event of a turn |
| `providers://changed` | `ProviderStatus[]` | A refresh ends |

Each event has a command that returns the same state, except `member://activity`: `room://changed` has `list_rooms` and `get_room`, `member://changed` has `get_room`, `message://appended` has `read_messages`, and `providers://changed` has `list_providers`. `member://activity` is a live view. A lost activity event loses only live text, and `get_room` gives the state of each member. `RoomSummary.lastSeq` is the value at the time of the read: no event keeps it current, so the UI takes the last `seq` from its messages.

The UI keeps these rules, and `tests/ipc.rs` checks them with the real hub:

- Listen first, then read.
- Hold each event of a part of the state that arrives while a read of that part runs, and apply the held events in order after the snapshot of the read. An event is a full value (a room, a member, a message by `seq`), and the hub sends it after its commit. An event that is older than the snapshot is thus always followed by its newer event, and the state ends on the newest value. An event applied before a read that is older than the event can go back to an old value with no event after it.
- On `core://resync`, read each snapshot again (`list_providers` with `refresh: false`, `list_rooms`, and `get_room` with `read_messages` of the room on the screen), with the same hold of events. Live activity stays as it is.
- A read that was in flight when the resync arrived does not count: its snapshot can be older than a lost event. Start a new read of each part after the resync. A read in flight can end first, but the new read decides.
- On a resync, replace the message cache of the room with the page of `read_messages` (the last 200 messages). Do not merge the page into the cache: a lost `message://appended` can have changed `failedFor` of a message older than the page. The UI keeps only the older pages that the user loaded, a bounded number of them, and reads them again (design 8.3).
- When the window comes back to the front (`visibilitychange` to `visible`, or focus), read each snapshot again, as on a resync. A resync that the core could not send when nothing else waited waits for the next event of the core (see below), and when the room is quiet no event comes.

`TauriSink` (`events.rs`): `AppHandle::emit` can wait until the main thread runs the script of the event. The hub and the member actors must never wait for the webview, so `emit` only puts the event in a queue, and one thread of the sink sends the events in the order of `emit`. The queue has two lanes:

- State events (each event except `member://activity`) wait in a lane of 1024. When the lane is full, the event is lost, and a `core://resync` takes the place of the last lost event in the order. Thus the UI gets each older event first, then the resync, then the newer events. One stall gives one resync with the count of lost events. While losses continue, the marker moves to each new loss, so the UI gets part of the events and the resync only when the lane has sent each event before the last loss. The state then converges.
- A state event or a resync that Tauri cannot send is a debt. When events or a resync wait in the sink at the moment of the failure, one resync for the debt goes after them, so the debt does not wait for a new event. When nothing waits, the next pushed event, of any kind, carries one resync for the debt, just before itself. A new try thus needs events that wait, and only a push adds them: each failure gives at most one new try, and a closed webview gives no loop.
- Not covered: when the last send of a failure stall fails, nothing waits and the core is quiet, the debt waits for the next event. A window that comes back to the front reads again (above). A window that stays in front keeps the old value until the next event of the core. The core has no timer for this case: it is not known that `AppHandle::emit` can fail while the same page stays alive.
- `member://activity` waits in a lane of 256. When the lane is full, the oldest activity event is dropped, so the newest live text stays. Activity never pushes out a state event, and gives no resync.
- The events of each room, and of all rooms, keep the order of `emit`. A lost event is never silent: the UI gets a gap in `seq` or a resync.
- The log gets one warning when a stall starts and one line with the count when it ends: a full state lane (the UI is slow) ends with the resync, a full activity lane ends when the lane is empty, and failed sends (Tauri cannot send) end at the first send that works. It holds the event name and never the payload.

```rust
pub enum UiEvent {
    RoomChanged(RoomSummary), MemberChanged(MemberView), MessageAppended(MessageView),
    Activity(ActivityEvent), ProvidersChanged(Vec<ProviderStatus>),
}
impl UiEvent {
    pub fn name(&self) -> &'static str;                              // the event name above
    pub fn is_state(&self) -> bool;                                  // false only for Activity
}
pub struct CoreResync { pub lost: u32 }                              // payload of core://resync; only the sink sends it
pub trait EventSink: Send + Sync { fn emit(&self, event: UiEvent); }   // never waits
pub struct TauriSink<R: Runtime> { /* AppHandle<R> */ }               // TauriSink::new(app)
pub struct RecordingSink { /* tests */ }
impl RecordingSink { pub fn new() -> Self; pub fn events(&self) -> Vec<UiEvent>; pub fn take(&self) -> Vec<UiEvent>; }
```

`src/core/events.ts` has one wrapper for each event except `core://resync`, and `onCoreEvent(handler)`, which listens to each event of `EVENTS` (also `core://resync`) and gives `CoreEvent = { name: <event name>; payload: <its payload> }`. The reducer of section 8.3 takes that `CoreEvent`.

### 8.3 State on the React side

The UI holds no source of truth. It keeps a cache that a pure reducer builds from snapshots and events (`src/state/reducer.ts`, tested with Vitest and no DOM). Nothing goes into `localStorage`.

```ts
type ReadName = "providers" | "rooms" | "room" | "messages";
type UiState = {
  core: { state: "starting" } | { state: "ready"; info: AppInfo } | { state: "failed"; error: CoreError };
  providers: ProviderStatus[];
  rooms: Record<string, RoomSummary>;
  roomsLoaded: boolean;                      // the first list_rooms result arrived
  activeRoomId: string | null;
  room: null | {
    members: Record<string, MemberView>;
    messages: MessageView[];                 // in seq order, no gaps
    activity: Record<string, { turnId: string | null; text: string; tool: string | null }>;
    stale: boolean;                          // a gap was seen: read again
  };
  readErrors: Record<ReadName, CoreError | null>;  // the last error of each read
};
type Action =
  | { type: "snapshot"; snapshot: RoomSnapshot; messages: MessageView[] }
  | { type: "event"; event: CoreEvent }      // one of the six events
  | { type: "rooms"; rooms: RoomSummary[] } | { type: "providers"; providers: ProviderStatus[] }
  | { type: "core"; core: UiState["core"] }
  | { type: "messages"; roomId: string; messages: MessageView[]; complete: boolean }  // one page of the read after a gap
  | { type: "older"; roomId: string; messages: MessageView[] }   // a page before the first cached message
  | { type: "refresh"; roomId: string; messages: MessageView[] } // cached messages read again
  | { type: "reading"; read: ReadName } | { type: "readFailed"; read: ReadName; error: CoreError };
```

Rules of the reducer:

- Listen first, then read the snapshot (the scaffold rule). An event for a `seq` that the cache has replaces that message.
- The controller (`src/state/controller.ts`) keeps the state, runs the reducer and starts the reads. The hook `useCore` (`src/state/useCore.ts`) gives its state to React (`useSyncExternalStore`). The controller checks after each change of the state, and after each read ends, if the state needs a read: no snapshot of the active room and no error (read the room), or `stale` and no error (read the missing messages). It does not use a React render to see a change, so a change that React would merge into one render is not lost. The table at the top of `controller.ts` lists the states and the next step of each.
- While a read runs, the controller holds back the events of the part of the state that the read returns (providers, rooms, or the active room). After the read result, it gives them to the reducer in order. Each event carries a full value, so this order always ends on the newest value. An event for a room part that arrives before the first snapshot changes nothing in the room: the read that follows it returns that change.
- `readPart` keeps one read of each part (providers, rooms, room) at a time (see below). Other reads can overlap it: a re-read of missing messages, an older page, a read again of kept older messages, `create_room`, and a refresh of the providers. Each gate numbers its events, and a read takes the mark (the next number) just before it is sent. When a full snapshot is applied (`list_providers`, `list_rooms`, `get_room` with its page), the controller drops the held events of that part that arrived before its mark: the snapshot already holds their change, and applied after it they could go back to an old value. Live activity is never dropped.
- `readPart` keeps one read of each part in flight. A read that is asked for while one runs (a resync, `reload`) sets "again": one more read starts when the read in flight ends, because that read can be older than the reason of the new one (design 8.2). Thus a storm of resyncs gives at most two reads of each part, and `resync()` resolves when the last read of each part ends. `create_room` gives a snapshot, so it is a read of the room too: a resync that arrives while it waits reads the room after its snapshot.
- Each snapshot read (a room read, `create_room`) takes a ticket in the order of its call. A snapshot with an older ticket than the last applied snapshot of its room is dropped. A room read whose room is no longer the active room is dropped.
- A value of a room summary has a time on the `rooms` gate: the number of its event or the mark of its read. A `list_rooms` result or a snapshot that is older than the summary in the cache does not replace it. A room that an older `list_rooms` result does not hold stays when its summary is newer than the list (a room of `create_room` whose commit came after the list was read). A `list_providers` result that arrives after a newer one (a plain read and a refresh) is dropped.
- A read of messages (a re-read or an older page) that was sent before a snapshot of the room arrived gives a page and an error that are older than the snapshot. The controller drops both.
- A `message://appended` with `seq` greater than the last `seq` plus one sets `stale` and is not kept. The controller then calls `read_messages` with `afterSeq` and merges each page (`messages`). A full page (200 messages) has `complete: false`, so `stale` stays set until the last page. Thus a lost event costs one read. A lost event of the newest message shows at the next event.
- A read of the missing messages that fails sets `readErrors.messages` and keeps `stale`. The controller does not read again by itself. "Read again" (`reload`) reads from the last cached `seq`. Each page must move the end of the cache or close the gap. A page that does neither (a page with nothing new while the gap stays, or a full page that does not join the cache) is an error of the same kind ("The messages after #n are missing."). Thus each run of reads has at most one read more than the count of missing messages, and a core that does not agree with itself cannot cause a loop of reads.
- `member://changed` replaces the member. The UI computes no state of its own.
- The UI takes the last `seq` from its cached messages, never from `RoomSummary.lastSeq`, which is the value at the time of the read.
- A snapshot of the active room replaces the message cache with its page (design 8.2), with one exception for the older pages that the user loaded (`loadOlder`). Messages that came live are never in the range of older pages. They stay only as the bridge between the range and the page.
  - The controller keeps the range of `seq` (`from` to `to`) of the older messages that `loadOlder` put in the cache. Messages that came live are never in this range.
  - At each room snapshot with the first page `seq` P, the window starts at `max(from, P − keepOlderPages × readLimit)` (2 × 200 messages). The snapshot keeps the cached messages from the window start up to its page, only while the window still holds a message of the range (window start ≤ `to`) and only when they join the page with no gap. The live messages between the range and the page then stay as the bridge. The page wins for a `seq` that both have.
  - After such a snapshot the range is `window start` to `min(to, P − 1)`. So the loaded pages stay across any number of later snapshots, for example the two room reads of a focus (`focus` and `visibilitychange`), while they join the page.
  - The room read then reads the kept messages again in pages (`refresh`), from the state after the snapshot, so that no kept message keeps a lost change (`failedFor`). One room read thus makes at most `keepOlderPages` more reads.
  - When live messages move the window past the range, or the older part does not join the page, the snapshot keeps nothing and ends the range. No message is read again after that. `hasOlder` is then `true` again: the timeline can load the older pages again.
  - `create_room` ends the range.
  - The live activity of the members stays.
- `resync()` of the controller reads each snapshot again: `list_providers`, `list_rooms`, and `get_room` with `read_messages` for the active room, with the rules above. The controller calls it on `core://resync`, and the hook when the window comes back to the front (`visibilitychange` to `visible`, or `focus`). Before the listeners exist it reads nothing. The switches on the event name have no `default` branch: a new event of the core fails the build until the UI handles it.
- `loadOlder()` reads the page before the first cached message (`read_messages` with `afterSeq` = first − 1 − limit) and puts the messages that join before it (`older`). It holds the room events during the read. Two calls share one read. A page that does not join, or a failed read, rejects with a `CoreError`: it is an action of the user.
- M1 shows one room: the first room of `list_rooms`. With no room it shows the setup form. A `room://changed` for a new room, when the UI shows no room, makes that room active.
- A read that fails sets its entry in `readErrors`. The UI shows the error with a control that reads again. A failed room or rooms read of a resync, while the room shows, shows above the timeline ("The room could not be read again"), and `reload()` reads that part again. An action of the user (`create_room`, `post_message`, `retry_member`, `list_providers` with `refresh`) rejects with a `CoreError`, and the control that sent it shows the message.

### 8.4 The room view and its parts

`RoomView` (`src/features/room/RoomView.tsx`) owns the layout of a room (PRD 11). The timeline (#70), the composer (#70) and the members panel (#71) each own one directory and fill one slot. Their props are their whole contract:

```ts
function Timeline(props: { messages: MessageView[]; members: Record<string, MemberView>;
  onLoadOlder?: () => Promise<void>; hasOlder?: boolean }): JSX.Element;
function Composer(props: { members: MemberView[]; disabled: boolean;
  onSend: (draft: MessageDraft) => Promise<void> }): JSX.Element;
function MembersPanel(props: { members: MemberView[]; providers: ProviderStatus[];
  activity: Record<string, { turnId: string | null; text: string; tool: string | null }>;
  onRetry: (memberId: string) => Promise<void> }): JSX.Element;
```

- `messages` is in `seq` order with no gap. `members` holds each member, also the human, by ID (`Timeline`) or in snapshot order (`Composer`, `MembersPanel`). `Timeline` and `MembersPanel` also get a removed member (`MemberView.removed`, PR #110), so that the timeline can show the name of each sender. `MembersPanel` must not show a removed member as active. `Composer` gets only the members that are not removed. `isRemoved` (`src/state/members.ts`) is the check.
- `disabled` is `true` when the room state is not `running`. `onSend` and `onRetry` reject with a `CoreError`. The part shows the message near its control.
- `onLoadOlder` and `hasOlder` (optional, added by issue #115): `hasOlder` is `true` when the core has messages before the first one in `messages` (its `seq` is above 1). `onLoadOlder` reads the page before it (at most 200 messages); the new messages then arrive in `messages`. It rejects with a `CoreError`. A resync (also each focus of the window) keeps the loaded older pages while they join the new last page and lie in the 400 messages before it, and reads them again (design 8.3). It drops the rest, and `hasOlder` is `true` again: the timeline asks for them again with `onLoadOlder`. Messages that came live are never in the range of older pages. They stay only as the bridge between the loaded pages and the last page. `RoomView` passes both props with a spread, so a `Timeline` that does not declare them still builds.
- **Timeline slot**: a flex column box with a fixed height that does not scroll. The root element of `Timeline` fills it (`flex: 1 1 auto; min-height: 0`) and scrolls (`overflow-y: auto`). `Timeline` owns its scroll element, for example with a ref to its root, to keep the view at the end or to go to the message of `replyTo`.
- **Composer slot**: below the timeline, with the height of its content. It does not scroll. `Composer` limits the height of its text box.
- **Header**: the room name, the state, the safety badges and the brief. The brief box shows at most 4 lines and scrolls, so that a long brief cannot take the height of the timeline.
- **The safety badge** (PRD 6.4, PRD 12 "Full auto is visible"). The app has one rule and one badge. The room header, the member cards, the note of the members panel, the setup form and the header of each message in the timeline (the sender, #70) use them.
  - The rule: `presetWarning(preset, kind)` in `src/features/members/presetWarning.ts` gives `"full_auto"`, `"unknown"` or `null` for a member that is not removed. It fails closed. Only `ask` and `edit_worktree` give `null` for an agent. An agent with no preset, a preset that the UI does not know, and a member kind that the UI does not know (with no known safe preset) give `"unknown"`. The human and an external member give `null`. Each `switch` has a `never` check, so a new `PermissionPreset` or `MemberKind` fails the type check. `roomWarnings(members)` gives the warnings of the members that are not removed, each one time, for the header and the panel note.
  - The badge: `PresetWarningBadge` (`src/features/members/PresetWarningBadge.tsx`) with `warning="full_auto"` ("Full auto") or `warning="unknown"` ("Safety unknown"). Both have the same look: a warning icon, the visible text, a text for a screen reader (`FULL_AUTO_NAME`, `UNKNOWN_PRESET_NAME`), and the full warning as the title (`FULL_AUTO_WARNING`, `UNKNOWN_PRESET_WARNING`). It never shrinks. The header shows one badge for each warning of `roomWarnings`; both can show. `FullAutoBadge` of the setup form is this badge with `warning="full_auto"`.
  - The badge imports its own CSS (`PresetWarningBadge.css`). Its selectors have two classes, so the shared `.badge` rule cannot override them in any order of the stylesheets.
- **Members slot**: a box with a fixed height that scrolls. `MembersPanel` needs no scroll code. A failed read of the providers shows above it.
- The slots keep a fixed height also in a small window (below 720 px wide the members go below the timeline).
- No part reads a class name or an element of `RoomView`. Each part keeps its styles in a CSS file in its own directory. It can use the tokens on `:root` and the classes `badge`, `badge-warning`, `muted`, `hint` and `field-error` of `src/styles.css`.
- The tests of `RoomView` and of the shell replace the three parts with test doubles (`src/features/room/testDoubles.tsx`). A change of a part needs no change to those tests.

### 8.5 Message bodies: the Markdown pipeline (#70)

A body is untrusted text, and agents read it raw. The timeline shows it as Markdown (PRD 11.2, PRD 12 "Rendering") with two rules: **the human sees each character that the agents read**, and **no body can block the main thread for more than a small fixed time**. `src/features/markdown/` holds the pipeline. The timeline and the composer use the same one, so that the "To" line of the composer finds `@names` exactly where the timeline shows text outside code.

| Stage | Where | What it does |
| --- | --- | --- |
| 1. `normalizeLines` | `pipeline.ts` | Takes away a leading U+FEFF, makes NUL U+FFFD, and makes `\r\n` and a lone `\r` into `\n`: the changes that micromark makes before it parses. Each later stage reads this text, with the same offsets. |
| 2. `plainReason` | `limits.ts` | One pass over the source, no regular expression. It sends known slow inputs to plain text before the parser: nesting 8, a run of 16 of `* _ ~ [ ]`, 6 backtick run lengths, a table fill estimate of 8000, a run of 32 link trail characters after a link start, a markup count of 2000 (`<!` and `<?` weigh 20), 32 KiB. |
| 3. The parse | a Web Worker (`parse.worker.ts`, `runner.ts`) | micromark with GFM, through `react-markdown`. One parse runs at a time. At 200 ms the runner terminates the worker, gives the reason `time`, and starts a new worker. With no `Worker` (jsdom), the parse runs on the calling thread. |
| 4. `finish` | in the worker | A walk of the HTML tree with a stack: depth 32, 2000 nodes, 600 table cells, 40 000 characters of text. Then the display rules of the hub (`hubCharacters.ts`, a copy of `validate.rs` that a test compares) on each text that shows. The tree becomes plain data (`BodyNode`) with only the allowed elements and properties. |
| 5. The render | main thread (`render.tsx`) | Fixed components: no `id`, `class`, `style`, `href` or `src` from a body. A link shows its address and title as text and does not navigate. No image loads. |

- **What shows as source text** (`visible.ts`): raw HTML, link reference definitions, footnotes, images, tables with more cells than columns, the label of a full reference link, the info text of a code fence, and the number of each ordered list item as the source writes it.
- **Plain text.** A body that a stage refuses shows as plain text with a note that tells why. Until the worker answers, a body shows as plain text with no note. Each row out of view shows plain text: the timeline parses the last 6 rows, the rows near the view (an `IntersectionObserver`), and the target of a reply link.
- **A worker that does not load.** A worker that fails before it posts `{ ready: true }` (an error, or no `ready` in 5 s) gives the reason `error` to each waiting job. The runner starts a new worker only for the next job. After 3 such workers in a row it makes no more workers, and each later job gets `error` at once. Thus each body shows as plain text, and the composer takes the names from the plain text and can send.
- **No DOM in the worker.** A worker has no `document`. `vite.config.ts` resolves `decode-named-character-reference` (a dependency of micromark) to its entry with no DOM code, in the build, in the worker build and in the dependencies of the dev server. `pnpm build` then runs `scripts/check-parse-worker.mjs`: it loads the built worker in a Node `vm` context with no `document`, and checks `{ ready: true }` and the answer to one job.
- **The cache** keeps the outcome of the last 300 bodies (by the normalised text), also a `time` outcome, so that a body is parsed once for the timeline and the composer.
- **The composer** parses the newest draft only, with at most one parse at a time, so typing never waits. While the newest text has no outcome, Send waits: the recipients of a send are always the ones that the "To" line shows. For the first 300 ms of a parse (`CHECKING_DELAY_MS`) the composer keeps the "To" line, the help and the look of Send of the last text with an outcome, so that a key press does not change the text and the height of the composer (issue #441). A new text in that time starts the 300 ms again. After that time the "To" line says "checking the names" and Send is disabled, until the newest text has an outcome: a key press does not show the old names again. An Enter or a click on Send while the parse of the newest text runs is kept for that exact text. When the outcome of that text comes, the composer sends it once, with the names of that outcome, only if that outcome lets it go (for example, not with no recipient in a room with no moderator). A change of the text, of the kind or of the Urgent toggle, a room that closes, and an unmount cancel it. A message never goes with the outcome of an older text.
- **Each body has an error boundary**, and the timeline has one as the last line: a failed body shows its header and its plain text, and the rest of the room stays.
- **Tests** (`src/features/markdown/`): the attack bodies of each review, random Markdown, and a word oracle (`testVisible.ts`, with its own self-test) that compares each word of the source with the DOM.

## 9. Testing plan

**`FakeDriver` (`drivers/fake.rs`).** A scripted driver with no process. A test gives it a script and reads a log of each call.

```rust
pub struct FakeProvider { /* implements DriverFactory */ }
impl FakeProvider {
    pub fn new(id: &str) -> (Arc<Self>, FakeControl);
    /// For tests of `cli_env` that need other flags or another executable name.
    pub fn with_descriptor(descriptor: ProviderDescriptor) -> (Arc<Self>, FakeControl);
}
pub const FAKE_MODEL: &str = "fake-model";   // the only model of `list_models`
impl FakeControl {
    /// The script of a member by ID. It replaces the script and its progress.
    pub fn script(&self, member: &MemberId, script: FakeScript);
    /// The first member with no script whose instructions hold `text` takes it.
    pub fn script_for_text(&self, text: &str, script: FakeScript);
    /// The script of each other member, copied at its first start or resume.
    pub fn default_script(&self, script: FakeScript);
    pub fn set_credential_state(&self, state: CredentialState);
    pub fn bus(&self, bus: Arc<dyn FakeBus>);
    pub fn calls(&self, member: &MemberId) -> Vec<FakeCall>;     // Start, Resume(id), Prompt(text), ...
    pub fn launches(&self, member: &MemberId) -> Vec<LaunchConfig>; // each start and resume
    /// Lets one `Wait` step continue. A release before the `Wait` is kept.
    pub fn release(&self, gate: &str);
    /// Simulates a crash. `false`: the member has no live driver.
    pub fn exit(&self, member: &MemberId, code: Option<i32>) -> bool;
    /// A turn that the CLI starts by itself (#195): `TurnStarted`, the steps,
    /// `TurnCompleted` with no input. Returns when its `TurnStarted` is in the
    /// channel. `false`: no live driver, or a turn runs.
    pub async fn cli_turn(&self, member: &MemberId, turn: FakeTurn) -> bool;
    pub fn members(&self) -> Vec<MemberId>;        // in the order of their first `create`
    /// Each break of the driver contract: a prompt in a running turn, a call
    /// after the supervisor read `Exited` or got `DriverError::Exited` (a call
    /// before the supervisor can know of the exit is correct), a call after
    /// `shutdown`, a call other than `shutdown` after a dropped call future, a
    /// script error. A test checks that the list is empty.
    pub fn violations(&self) -> Vec<String>;
    /// The tasks of the drivers that run now. A dropped driver aborts its turn task.
    pub fn live_tasks(&self) -> usize;
    /// Each task of the drivers holds a token of that core, so that its
    /// `Core::abort` also waits for them. The control keeps a weak token.
    pub fn hold_core_token(&self, token: WeakCoreToken);   // core.weak_token()
}
pub struct FakeScript {
    pub start: FakeStart,                // Ok { route }, LoginNeeded, StartCheck(..), Hang
    pub starts: Vec<FakeStart>,          // used in order before `start`
    pub resume: FakeResume,              // Ok, UnknownSession, Fail, Exited(code)
    pub resumes: Vec<FakeResume>,        // used in order before `resume`
    pub errors_before_ready: usize,      // recoverable `Error` events before `SessionReady`
    pub first_turn: FakeTurn,
    pub turns: Vec<FakeTurn>,            // used in order
    pub then: FakeTurn,                  // used when `turns` is empty
}
pub struct FakeTurn {
    pub steps: Vec<FakeStep>,
    pub deltas_before_return: usize,     // `TextDelta` events that `prompt` sends before it returns
    pub reject: bool,                    // `prompt` returns an error and starts no turn
}
pub enum FakeStep {
    Text(String),
    Send { to: Vec<String>, body: String, kind: Option<MessageKind> },   // calls the bus tool `send`
    Tool { tool: String, args: serde_json::Value },                      // a different bus tool
    Usage { context_tokens: u64, context_window: Option<u64>, input: u64, output: u64 },
    Event(DriverEvent),                  // any event as it is; the only step that runs after `End`
    Wait(String),                        // waits for FakeControl::release
    Error { message: String, kind: ErrorKind, recoverable: bool },
    Exit(Option<i32>),                   // the process exits in the turn
    End(StopReason),                     // default at the end: Completed
}
#[async_trait]
pub trait FakeBus: Send + Sync {
    async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome;
}
pub enum FakeCall {
    Start, Resume(SessionId), Prompt(String), Steer(String), Interrupt, Compact(Option<String>),
    ListModels, ListSessions, AnswerPermission(PermissionId), SetModel(String),
    SetPermissionPreset(PermissionPreset), Shutdown,
}
```

A `Send` or `Tool` step sends `ToolCall` (name `mcp__room__<tool>`) and `ToolResult`. A turn with no `End` step ends with `Completed`. The turns of `turns` continue in order over a new driver of the same member, after `Exited`. `start` and `resume` refuse a model other than `FAKE_MODEL` with `InvalidConfig`. `interrupt` ends the running turn with `Interrupted` and each input of the turn, also the steered inputs. `FakeControl::exit` stops a running turn with no `TurnCompleted` and sends `Exited`.

`FakeDriver` panics when `prompt` is called while a turn of a prompt runs, and records the violation (while a turn of `cli_turn` runs, `prompt` returns `TurnRunning`, as the contract says), so that a test sees it also when the panic is in a task that it does not join. Each test with it thus checks "one turn at a time". It needs no sleep: a `Wait` step and `FakeControl` make each interleaving exact.

No event follows `Exited`, and no event of a turn follows its `TurnCompleted` (except the `Event` steps after `End`, such as a late `ToolResult`). Each event goes out under one lock that also guards the end of a turn, so this holds on a multi-thread runtime. A stress test checks it. No event arrives after `shutdown` returned or after the driver was dropped, also an `Exited` of `FakeControl::exit`: each send checks the state and puts the event in the channel in one step under the state lock, as section 2.2 requires, and a stress test on a multi-thread runtime checks it. The fake keeps the invariant of section 2.2 for each task that it starts: the turn task (its events, and the start of each bus call: the check of the state and the first poll of `FakeBus::call` are one step under a start lock that `Drop` and `shutdown` also take) and the exit task of `FakeControl::exit` (an exit that races the drop is aborted at once). Thus, when `drop` or `shutdown` returns, no event and no new bus call follows, and each task ends with no help of the receiver. A bus call that started before the close stops at its next await and gives no `ToolResult`. Wait for `live_tasks() == 0` before reading the bus: then no new bus call of the driver follows. This is not sufficient for a read of the hub: a command that a bus call gave to the hub before the close can commit after `live_tasks() == 0`. Section 2.2 gives the exact methods. The method with a hub round trip holds only for a `FakeBus` in the process; with an `HttpFakeBus`, use a gate or `Core::abort` (section 2.2). Two stress tests on a multi-thread runtime check this. `interrupt` and `FakeControl::exit` do not take the start lock, so a bus call can start after they returned (between the check of the gate and the first poll). The invariant names only `drop` and `shutdown`. `FakeControl::exit` must not take the start lock: a bus that calls it in the first poll of its call would block. A `FakeBus` must not drop or shut down the driver in the first poll of its call: the start lock is held then, and it is not reentrant. The fake records the thread that holds the start lock, and the close panics with a clear text in that case, not a hang. `FakeControl::exit` and `release` from a bus are safe. Each call on an exited driver returns `DriverError::Exited`. Each `Event` step after `End` arrives: the turn task starts only after `prompt` stored its abort handle. Each event goes out under the one lock, so with a full channel and no reader, `interrupt` and `shutdown` also block: a hang there means that the supervisor does not read its events.

With more than 256 `errors_before_ready` or `deltas_before_return`, a supervisor that does not read events while the call is pending blocks: this proves the rule of section 2.2.

Three ways give a member its script although the hub makes the member IDs: one `FakeProvider` for each agent with `default_script`; `script_for_text` with a text of the agent prompt; or `script` by ID when the test makes the room before the supervisor runs.

**Log checks.** `logging::capture(level)` keeps the log lines of the current thread until it is dropped, for the tests that check that no token, bus URL, environment value or message body is logged. Use it on the current-thread runtime.

| Test set | Where | Needs |
| --- | --- | --- |
| Unit tests of each module | Beside the code | Nothing external. A temporary database. |
| Routing rules 1 to 3 (PRD 7.2), one test for each rule and each reject | `hub/routing.rs`, `hub/actor.rs` | |
| State machine, one test for each row of the table in 4.2 | `supervisor/machine.rs` | |
| Turn input and protocol card, compared with the exact text of PRD 7.4 and 8.3 | `supervisor/turn_input.rs`, `card.rs` | |
| Property test (PRD 13) | `tests/hub_property.rs` | `proptest`, the real hub and store |
| Parser replay | `drivers/claude/`, `drivers/codex/` | `tests/fixtures/` |
| M1 scenario | `tests/m1_scenario.rs` | The real core with `FakeProvider` and the HTTP bus |
| Architecture | `tests/architecture.rs` | The source files |
| UI reducer and components | `src/**/*.test.ts(x)` | Vitest |
| Live tests | `tests/live_*.rs` | Real CLIs. Only with `AICHATROOMS_LIVE_TESTS=1`. |

**Property test.** The test plays the supervisor against the real hub and a temporary database. `proptest` makes a list of operations: a human send to a set of agents, an agent send in a turn, a claim, a finish with `Done`, a finish with `Retry`, a crash (drop the hub and the store, open the file again, run `recover`). After the list, the test runs each member until nothing is pending. It checks: the `seq` values of each room are 1 to n with no gap. Each delivery is `done` or `failed`. A `failed` delivery has three attempts. No delivery exists for the sender of its message. Each message that was acknowledged before a crash is in the log after it.

**Fixture replay.** Each driver has a list `TESTED_VERSIONS`. For each version, a test reads the recorded files in `src-tauri/tests/fixtures/<cli>-<version>/` and runs each line through the real parser. A missing directory fails the test. The driver issues copy the fixtures that they need from `spikes/fixtures/`. `spikes/` is throwaway. A person records fixtures. CI never does.

**M1 scenario.** The test starts the real core in a temporary directory with two `FakeProvider` values, and the fake agents call the bus over HTTP with an MCP client. The scripts do three review and fix round trips. Then the test drops the core in the middle of a turn, starts it again on the same directory, and checks that each agent resumed its session, that the turn ran again, and that no message is lost.

**Live tests.** They run the two real drivers on the subscription login with the cheapest model of `list_models` and low effort: start, one turn with a `send` to the bus, a kill of the process and a resume. One test runs the "done when" scenario of M1 with one agent of each provider.

**CI** runs `pnpm check:ci` on each PR and each push to `develop`, on macOS and on Linux: the bindings check, the TypeScript type check, the linter, Vitest, the Rust format check, clippy and `cargo test` (all sets but the live tests). Locally, `pnpm --dir <worktree> check` runs the same sequence. `AGENTS.md`, "Commands", gives the details. CI has no CLI and no login.

## 10. PRD problems found

The same PR corrects the PRD for each item.

| # | PRD | Problem | Change |
| --- | --- | --- | --- |
| 1 | 6.1, `fn events(&mut self) -> mpsc::Receiver<DriverEvent>` | A method that can give the receiver only one time is a trap. The supervisor must also drain events while a driver call is pending. | The supervisor makes the channel. The driver gets the sender when the factory makes it. The method is removed. |
| 2 | 6.1, `Result<T>` and "returns `Unsupported`" | The error type is not defined. | `DriverResult<T>` with `DriverError`. `list_sessions` takes `&mut self`, so the trait needs no `Sync` bound. |
| 3 | 6.1, "`LaunchConfig` carries: executable ..." | One Codex process serves all members, so the executable and the environment are not values of one member. | The executable, the environment and the scratch directory go to the driver through `DriverFactory::create`. `LaunchConfig` keeps the values of one member. The PRD names `DriverFactory`. |
| 4 | 10, `deliveries.turn_id` | The supervisor claims deliveries before `prompt` returns the turn ID, and one turn can answer two inputs. | New column `deliveries.input_id`. `turn_id` is set when the turn completes. |
| 5 | 9 and 12, "Tokens are ... stored hashed" | Each start of an agent gets a new token (PRD 9), and no agent process outlives the core. A stored hash has no reader. | The hash lives in memory. A token is valid while the core runs. `members.token_hash` stays for external members. |
| 6 | 10 | No place for the error and the route of a member, for the route of a session, or for the record of child processes. | New columns `members.status_json` and `sessions.route`. New table `child_processes`. |
| 7 | 7.4, "`done` on `TurnCompleted`" | A turn that failed did not handle its messages. | `Completed` and `Interrupted` give `done`. `Failed` returns the deliveries to `pending` and counts one attempt. A shutdown of the app and a login error count no attempt. |
| 8 | 7.1, `depth` | Not defined for an agent message in a turn with no input message, such as the first turn. | The depth is 1 before the first delivery turn of the agent, and the depth of its last delivery turn after it (owner decision of 2026-12-08, issue #195). |
| 9 | 8.1, `starting` | "First turn completes, to `idle`" is not true for a resumed session. It needs no first turn. | A resumed member goes to `idle` at `SessionReady`. |
| 10 | 9, `send` and `read_log` | The result of `send` does not tell an agent that nobody got a turn. `since_seq` does not say if it is inclusive. The form of "all" in `to` is not defined. | `send` returns `{seq, delivered_to, to_human}` (section 5.2). `read_log` returns messages with `seq` greater than `since_seq`. `all` is a reserved name, and a leading `@` is ignored. |
| 11 | 13, M1 row | No approvals tray exists before M3, but the default preset asks. | The interim rule: each M1 agent runs on Full auto, with the badge. Only the subscription route starts an agent in M1. |
| 12 | 2 (D12), 5, 8.7, 9, 13 | Old identifiers. | `aichatrooms bus-proxy`, `.aichatrooms/`, the branch prefix `aichatrooms/`, `AICHATROOMS_LIVE_TESTS`. |
| 13 | 5, layout | The layout has no place for shared types, process code and the environment code. | `model/`, `process/`, `cli_env/` and `state.rs` are added. |
| 14 | 5 "Process cleanup", 10, 14 | The mechanism was a *verify*. Spike #18 answers it. | The stop procedure with its callers, the watchdog and the startup sweep replace the candidate. PRD 10 gets `child_processes`. The risk "Orphaned processes" names the tested mechanism and its limits. |
| 15 | 5 "Agent process environment" (a), (b), (c), (f) | The probe, the discovery and the Keychain question were *verify* marks. Spike #33 answers them. | The tested rules replace the marks: the marker rule, key removal after the probe, the fallback list, the Keychain result, and the warning about `open` from a terminal. |
| 16 | 6.1, 7.1, 7.4, 10 | A CLI can start a turn with no user message (issue #195: Claude Code 2.1.335 at the end of a background task). The PRD had no rule for it, and `turns.trigger` had no value for it. | 6.1 and 7.4: the driver reports such a turn, and the member is busy until its end; the turn delivers nothing and counts no attempt. 7.1: such a turn takes the depth of the last delivery turn. 10: `trigger` gets `cli`. |

Not changed, and still open:

- Closed by the owner on 2026-12-08 (issue #195): a turn that the CLI starts by itself takes the depth of the last delivery turn of the member, not depth 1, so that a background task cannot reset the depth past the cap of PRD 7.5 (section 4.1, step 3; item 8).

- M1 runs all agents of a room in one working directory, because worktrees are M2. Two agents can edit one file at the same time. The M1 scenario is a review and fix loop with addressed messages, so one agent works at a time in practice.
- Closed by #65: `rmcp` 3.12.1 gives the tool handler the extensions of the HTTP request (`http::request::Parts`), so one `rmcp` service serves each member. The HTTP tests of `bus_mcp/server.rs` prove it.
