# PRD: Agent Rooms — a desktop app for multi-agent chat rooms

Dec 3, 2026 · @Adam Hanna

## 1. Summary

Agent Rooms (working name) is a desktop app where one person creates chat rooms, puts several AI coding agents in each, and lets them hand work to one another. The app starts and drives every agent itself. There is no terminal and no polling: when a message arrives for an agent, the app starts that agent's next turn with the message in it.

### Goals for v1

- Several rooms run at once, each with 2 to about 8 agents plus the human.
- One room can mix providers: Claude Code and Codex at launch. The driver trait keeps the core free of provider names, so that another provider can be added later without changing the core.
- Each room has a moderator agent that routes messages nobody addressed. Its provider, model and effort are chosen like any other agent's.
- The user creates a room with its agents (name, role, prompt, provider, model, effort), adds or removes agents later, and can bring an existing CLI session into a room with its context intact.
- Context is managed per agent: a context meter, manual and automatic compaction, and restart with a handoff note.
- The human is a full member: reads everything, posts, answers permission requests, pauses a room.
- Nothing is lost. Every message is saved before delivery, and a crash or restart resumes each room where it stopped.
- Every provider runs on the user's subscription login: a Claude subscription for Claude Code and a ChatGPT plan for Codex. The app never requires an API key. The subscription login is the route that must work. An API key is the fallback: the app uses it only when the provider has no subscription login.

### Non-goals for v1

- Remote or multi-user use. One person, one machine, localhost only.
- Calling model APIs directly. The app drives the vendor CLIs and uses whatever login each CLI already has.
- An embedded terminal or code editor. Tool output and diffs are shown read-only.
- Agents on other machines, mobile clients, cloud sync.
- Automatic merging between agents' git worktrees.
- Gemini CLI, and the generic Agent Client Protocol (ACP) driver. The owner removed them from the scope on 2026-12-03. See section 5, "Deferred: Gemini CLI and ACP".

## 2. Decisions and open questions

Moving everything into the app changes the core design: the app drives each agent through its headless protocol, so delivering a message is the same act as starting that agent's next turn. The earlier wake mechanisms (blocking wait tool, channels, tmux keystrokes) are no longer needed for agents the app runs.

| # | Decision | Choice in this PRD | Reason |
| --- | --- | --- | --- |
| D1 | How agents are driven | Headless structured protocols over stdio. No terminal, no PTY. | The app owns the turn loop, so push delivery, idle detection, compaction and permission prompts are all direct calls. |
| D2 | Which protocols | Native drivers for Claude Code and Codex. No other provider is in the scope. The generic ACP driver for Gemini CLI and other ACP agents is deferred (section 5, "Deferred: Gemini CLI and ACP"). | Compaction, resume and effort must be first-class for Claude and Codex. The owner decided on 2026-12-03 to consider only these two providers for now. |
| D3 | Credentials | The app stores none. Each CLI uses the subscription login it already has. This is the route that must work for every provider. The app removes API-key environment variables from agent processes by default. A provider with no subscription login runs on an API key if one is present. A provider with neither is an error. The app checks which route a session uses and shows it. The app does not need the plan of the subscription and does not store it. Section 5, "Agent process environment". | Keeps subscriptions usable and keeps secrets out of the app. Claude Code, and `codex exec`, use a key in place of the login when one is set (`docs/drivers.md`, #32), so a key left in the environment would bill the user without notice. |
| D4 | Platform | macOS first. Linux must build but is not a release target. Windows, native and WSL, is deferred until after v1. | The owner develops on macOS. Section 5 keeps the Windows and WSL design notes. |
| D5 | Stack | Tauri 2. Rust core on tokio. SQLite. React and TypeScript frontend. | As requested. One process, one installer. |
| D6 | Moderator | An ordinary agent member with the moderator role and extra bus tools. | Provider, model and effort come for free from the member config. |
| D7 | How agents talk to the room | An MCP server hosted by the app on localhost. Each member's connection carries a token that fixes its room and name. | MCP is the one interface all three CLIs share. Agents cannot misstate who they are. |
| D8 | Existing sessions | Adopted by resuming the vendor session ID under the app's control. The terminal copy must be closed first. | Two processes on one session diverge. |
| D9 | Rooms per session | One agent session belongs to one room. | Avoids context from one room leaking into another. |
| D10 | Code isolation | Each agent that can edit files gets its own git worktree by default. | Agents editing one tree at once corrupt each other's work. |

### Open questions for the owner

- [x] D4 is resolved: macOS first. Windows and WSL are deferred until after v1.
- [ ] Confirm each vendor's terms allow driving its CLI headlessly from your own app on a subscription login. Under the subscription requirement there is no API-key fallback for the product goal. Thus a vendor that does not allow it is a blocker for that provider. The owner must decide before M1.
- [ ] Pick the default permission preset for new agents: ask for everything, auto-approve edits inside the worktree, or full auto. The owner decided on 2026-12-03 that Full auto must be available for each agent, as in vibe-code. Which preset is the default is still open.
- [ ] Should external members (section 6.5) ship in v1? They are in the last milestone and can be cut.
- [ ] Product name. "Agent Rooms" is a placeholder.

## 3. Concepts

These terms are used with exactly these meanings in the rest of the document and should become the names in the code.

| Term | Meaning |
| --- | --- |
| Room | A named workspace with a brief, a member list, an ordered message log and an optional repo path. Rooms are independent and run in parallel. |
| Member | A participant in one room. Its kind is `agent`, `human` or `external`. A member name is unique within its room. |
| Agent | A member backed by a vendor CLI process that the app starts and drives. |
| Moderator | An agent member with the moderator role. It is an LLM. It routes unaddressed messages, assigns work and can close the room. At most one per room. |
| Supervisor | The part of the app, written in Rust and not an LLM, that starts, stops, resumes and compacts agent processes and tracks their state. |
| Hub | The part of the app that stores messages and decides who receives them. |
| Driver | The adapter between the supervisor and one CLI's headless protocol. One implementation per protocol. |
| Session | The vendor-side conversation an agent is attached to, identified by the vendor's session or thread ID. |
| Turn | One run of an agent, from receiving input to going idle. |
| Delivery | Handing a message to a recipient by starting, or queuing for, a turn that contains it. |
| Bus tools | The MCP tools each agent uses to talk to its room. |
| Protocol card | Short standing instructions given to every agent: its name, the roster, how to use the bus tools, the room rules. |
| External member | An agent the app does not drive. It joins over MCP from its own terminal, with reduced features. |

The request used "moderator/supervisor" as one thing. This document splits them: the moderator is an agent you configure, and the supervisor is app code.

## 4. User flows

Seven flows define v1. Each is something the user does entirely inside the app.

### F1. Create a room

1. The user clicks New room and enters a name, a brief, and optionally a repo path.
2. The user adds agents, from scratch or from a saved template. Each agent has: name, role, provider, model, effort, prompt, permission preset, and worktree on or off.
3. The user marks one agent as moderator, or chooses no moderator.
4. The user clicks Start. The supervisor creates worktrees and starts every agent's session with the protocol card, the brief and the agent's prompt. Each agent shows Ready when its first turn completes.
5. The user posts the first message, which is normally the task.

An agent that fails to start shows its error and a Retry button. It does not block the others.

### F2. Add an agent to a running room

1. In the members panel the user clicks Add agent, then New agent, and fills in the same form as F1.
2. The user picks how the newcomer catches up: the last N messages, or a summary the moderator writes.
3. The hub posts a system message that the agent joined. Other agents see the new roster at their next turn. Joining does not start a turn for them.

Removing an agent ends its session, keeps its messages, and leaves its worktree on disk.

### F3. Bring an existing session into a room

This covers two agents the user has been coordinating by hand in terminals.

1. The user clicks Add agent, then Existing session, and picks the provider.
2. The app lists that provider's recent sessions with first prompt, working directory and last-active time, filtered to the room's repo path. The user can also paste a session ID.
3. The app tells the user to exit that session in the terminal, and the user confirms.
4. The supervisor resumes the session through the driver, attaches the bus tools, and sends the protocol card as the session's next turn.
5. The agent appears in the room with its earlier context intact.

Model and effort are editable at adoption only where the provider allows changing them on resume. Otherwise they are shown read-only.

### F4. Post as the human

- The composer supports `@name` and `@all`. A message with a recipient goes straight to it.
- A message with no recipient goes to the moderator. In a room with no moderator the composer requires a recipient.
- The user can stop any agent's running turn, and can mark a message urgent so it is injected into a running turn where the driver supports steering.

### F5. Compact or restart an agent

1. Each agent shows a context meter. The user clicks Compact and may type what to keep.
2. The supervisor waits until the agent is idle, runs the compaction, re-sends the protocol card, and posts a system event with the before and after sizes.
3. Restart with handoff is offered beside it: the agent writes a handoff note, its session ends, and a fresh session starts from the card, the brief and the note.

### F6. Answer a permission request

1. An agent asks to do something outside its permission preset.
2. The approvals tray shows the agent, the tool, the exact input and the working directory. The choices are Allow once, Always allow this for this agent, and Deny with a reason.
3. That agent shows Needs approval until answered. Other agents keep working.

### F7. Pause, close and reopen

- Pause stops all deliveries in a room. Running turns finish. Messages keep queuing.
- Close ends every session in the room and marks it read-only. It can be reopened, which resumes each session by ID.
- Quitting the app pauses every room. On launch, rooms that were running resume and undelivered messages are delivered.

## 5. Architecture

The app is one Tauri process. The Rust core holds all state and runs every agent as a child process. The webview only renders.

&#91;embedded content: architecture · UI, Rust core, agent processes\]

A message enters through the bus, the hub stores and routes it, and the supervisor starts the recipient's next turn through its driver.

### Components

| Component | Responsibility | Notes |
| --- | --- | --- |
| UI | Renders rooms, members, transcripts, approvals. Sends user actions. | React and TypeScript in the Tauri webview. Holds no source of truth. Uses Tauri commands for requests and Tauri events for streams. |
| Hub | Rooms, members, the message log, routing, deliveries, guardrails. | One actor owns all writes, so message order per room is total. |
| Supervisor | One actor per agent member. Owns that member's driver, state machine and turn queue. | A member runs one turn at a time. |
| Drivers | Start, resume, prompt, interrupt and compact a vendor CLI over stdio. | `ClaudeDriver`, `CodexDriver`. Section 6. |
| Bus MCP server | Serves the bus tools to agents. | Streamable HTTP on `127.0.0.1`, random port, one URL per member containing its token. |
| Store | SQLite in WAL mode in the app data directory. | Migrations from day one. Section 10. |
| Worktree manager | Creates and removes git worktrees for agents. | Under `<repo>/.agentrooms/worktrees/<room>/<member>` by default. |

### Rules the implementation must keep

- A message is committed to SQLite before any delivery for it is attempted.
- All hub mutations go through one channel to one task. No other code writes messages, deliveries or routing rows.
- On startup the core resets every delivery left in `in_turn` to `pending` and resumes sessions for rooms that were running.
- The UI can be closed and reopened without affecting agents. Agents stop only when the core exits.
- Child processes are killed when the core exits. Orphans must not survive a crash of the core. See "Process cleanup" below.
- The core removes the route variables from the environment of every agent process. These are the API-key and token variables, and the variables that select another provider or endpoint. The tested list for Claude Code and Codex is in `docs/drivers.md`, "Variables to remove". The only exception is a provider that has no subscription login and has an API key: the core keeps the key variables of that provider. See "Agent process environment" below.

### Launch environments

Each agent has a launch environment. It is stored in `members.launch_env` and carried in `LaunchConfig`. In v1 the only value is `native`, which spawns the CLI directly as a child process of the core. The v1 UI has no launch environment control. The field stays in the data model so that the later Windows and WSL work needs no schema change.

### Process cleanup

No agent process stays alive after the core exits. This includes a crash of the core. The requirement is the same on every platform.

The mechanism on macOS and Linux is not proven. *verify* in M0. The candidate has two parts:

- Start each agent in its own process group. Kill that group when the agent stops and when the core exits.
- A crash runs no exit code. Thus the core records each child process in the database. On startup it sweeps for recorded processes that are still alive and kills them. Process IDs are reused, so the sweep must confirm that a recorded process is still the agent before it kills it.

M0 must also show that the processes an agent starts, such as its tools, die with the agent.

### Agent process environment

Every agent must run on the user's subscription login (D3). The environment that the core gives to an agent process decides whether the CLI is found, whether the login is found, and which route pays for a turn. The facts below that come from vibe-code are not yet tested for this app. See `docs/reference/vibe-code/`.

- **(a) Login-shell environment.** A GUI app that Finder or launchd starts does not have the user's `PATH` or shell variables. Thus the core reads the login-shell environment once at start and uses it as the base for every agent process. Use the approach of vibe-code's `shellenv.rs` (*verify*, `docs/reference/vibe-code/app.md` section 3). Run the user's shell as a login shell. Print a marker, then the output of `env -0`, then a second marker, and read only the bytes between the markers. Apply a timeout. Start the shell with `setsid`, so that an interactive shell cannot stop the app. When `SHELL` is unset, use the shell of the user's account, not `/bin/sh`. The core never logs the values.
- **(b) CLI discovery.** The core looks for each CLI in this order: the explicit setting, then `PATH`, then known fallback locations. A configured path that does not exist is an error. It is not a fall-through to the next step.
- **(c) Key stripping.** The core removes the route variables in "Rules the implementation must keep" from each agent process. Spike #32 tested this for Claude Code and Codex. Claude Code uses `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` or `CLAUDE_CODE_OAUTH_TOKEN` in place of the login. `codex exec` uses `CODEX_API_KEY` in place of the login. `codex app-server` ignores the Codex key variables. Key stripping does not prove the route, because a settings file can also change it. That is the reason for (d).
- **(d) Positive route check.** Each driver confirms that a session is on the subscription login, and the app shows the route. The driver does the check before the first turn. Spike #32 tested the signals for Claude Code and Codex (`docs/drivers.md`, "Subscription route details (#32)"):
  - Claude: the `account` object in the reply to the `initialize` control request. The session is on the subscription login when `subscriptionType` is present, `apiProvider` is `"firstParty"`, and `apiKeySource` and `tokenSource` are absent. `claude auth status --json` gives the login state with no session and no turn. `apiKeySource` in the init event is not a signal of a login: it is `"none"` also when there is no credential.
  - Codex: `account/read` on `codex app-server`. `account.type` is `"chatgpt"`, `"apiKey"`, or `account` is `null`. `codex login status` gives the same state. The stream of `codex exec` has no route signal.
  - The driver tests only that a plan field is present. It does not compare the value, and the app does not store it.
- **(e) Credential states.** The core finds the state of each provider with the no-turn check, with the route variables removed. The states are:
  - Subscription login present: the agent runs on it. The core removes the route variables.
  - Login needed: a login was present and is now expired or logged out, or a turn fails with a login error. The app tells the user to log in and gives the command. It does not start a turn. This is not the missing-key error. The CLIs do not tell "never logged in" apart from "logged out", so the app also uses this state when it cannot tell.
  - No subscription login, API key present: the agent runs on the key. The core keeps the key variables of that provider. The app shows the route as API key. This is not an error.
  - No subscription login and no API key: an error. The app shows it to the user and names the two ways to fix it.
  - A missing API key is an error only in the last state.
- **(f) Open question: macOS Keychain.** Can the child processes of a GUI-launched app read a login that the CLI stores in the macOS Keychain? vibe-code gives no evidence. Its recorded output is from Linux, where the login is a file. On macOS, Claude Code keeps the login in the Keychain and Codex keeps it in `~/.codex/auth.json` (#32, from a terminal). *verify* in M0, from a real app bundle (#33).

### Deferred: Gemini CLI and ACP

Gemini CLI and the generic ACP driver are not part of the current scope. The owner decided this on 2026-12-03. The providers are Claude Code and Codex only.

- No milestone in section 13 builds or tests an ACP driver, and no M0 spike runs against Gemini CLI.
- The "ACP agents" column in section 6.2, and the other ACP notes in this document, stay as design notes for later work. They are not requirements, and none of them is tested.
- The driver trait and the rule that provider names stay out of the hub and the supervisor do not change. They keep a later provider possible.

### Deferred: Windows and WSL

Windows is not part of v1. These notes keep the design work done so far. They are not v1 requirements, and no milestone in section 13 tests them.

- **Launch environments.** Coding CLIs on Windows often live in WSL, so on Windows an agent runs natively or inside a WSL distro. `launch_env` gets a second form, `wsl:<distro>`. It spawns `wsl.exe -d <distro> --cd <path> -- <cli> <args>` and talks to it over the same stdio pipes. The agent form (section 11.6), the settings defaults (section 11.8) and flow F1 get a Launch environment select: Native, or one entry per installed WSL distro.
- **Path translation.** The core translates paths between Windows and WSL forms when it passes a working directory or a worktree path.
- **Process cleanup.** Use a job object so that orphans cannot survive a crash of the core. Keep the startup sweep.
- **Bus networking.** Under WSL2's default networking, loopback inside a distro is not the Windows host, so the bus can be unreachable from WSL. Test these options: mirrored networking, binding the bus to the WSL adapter as well, or resolving the host address from inside the distro. Pick one and document it. The token is required on every path.
- **Adopted sessions.** A session lives where it was created. A session started inside WSL can only be resumed inside WSL, with paths as that side sees them. Set the launch environment from where the session was found. Scan session stores in each environment separately.
- **Interrupt.** SIGINT is awkward for a child process on Windows. Verify how the `ClaudeDriver` interrupts a turn there. The Node sidecar in section 6.2 is the fallback.
- **Spikes.** Run the M0 spikes again, natively on Windows and inside WSL, before a Windows release.
- **Open question.** Are the owner's Claude Code and Codex installs on Windows native, in WSL, or mixed?

### Suggested crates and layout

Crates: `tauri` 2, `tokio`, `sqlx` with SQLite, `axum`, `rmcp` for the MCP server, `serde_json`, `tracing`. Verify current versions before pinning.

```
src-tauri/src/
  hub/          rooms, routing, guardrails
  supervisor/   member actor, state machine, turn queue
  drivers/      mod.rs (trait), claude.rs, codex.rs, external.rs
  bus_mcp/      MCP server and tool handlers
  store/        migrations, queries
  worktree.rs
  commands.rs   Tauri commands
  events.rs     Tauri event payloads
src/            React UI
```

## 6. Agent drivers

Every provider sits behind one Rust trait. The hub and supervisor never mention a provider by name. Adding a provider means adding a driver.

### 6.1 The trait

```rust
#[async_trait]
pub trait AgentDriver: Send {
    fn capabilities(&self) -> Capabilities;
    async fn start(&mut self, cfg: &LaunchConfig) -> Result<SessionId>;
    async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> Result<()>;
    async fn list_sessions(&self, cwd: &Path) -> Result<Vec<SessionSummary>>;
    async fn prompt(&mut self, input: TurnInput) -> Result<TurnId>;
    async fn steer(&mut self, input: TurnInput) -> Result<()>;
    async fn interrupt(&mut self) -> Result<()>;
    async fn compact(&mut self, keep: Option<String>) -> Result<()>;
    async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> Result<()>;
    async fn set_model(&mut self, model: &str, effort: Effort) -> Result<()>;
    async fn shutdown(&mut self) -> Result<()>;
    fn events(&mut self) -> mpsc::Receiver<DriverEvent>;
}

pub struct Capabilities {
    pub resume: bool,
    pub list_sessions: bool,
    pub steer: bool,
    pub compact: bool,
    pub set_model_live: bool,
    pub effort_levels: Vec<Effort>,
    pub reports_context_usage: bool,
    pub permission_requests: bool,
}

pub enum DriverEvent {
    SessionReady { session_id: SessionId },
    TurnStarted { turn_id: TurnId },
    TextDelta { text: String },
    ToolCall { id: String, name: String, input: Value },
    ToolResult { id: String, ok: bool, summary: String },
    PermissionRequest { id: PermissionId, tool: String, input: Value },
    Usage { context_tokens: u64, context_window: u64, input: u64, output: u64 },
    TurnCompleted { turn_id: TurnId, stop: StopReason },
    Compacted { before_tokens: u64, after_tokens: u64 },
    Error { message: String, recoverable: bool },
    Exited { code: Option<i32> },
}
```

`LaunchConfig` carries: executable, launch environment (`native` only in v1), working directory, model, effort, the text to append to the system prompt (protocol card, brief, agent prompt), the bus MCP URL, and the permission preset. A method the provider cannot support returns `Unsupported`, and the UI hides the matching control using `capabilities()`.

### 6.2 How each driver maps the trait

Cells marked *verify* are the coding agent's first job in milestone 0. The rest is taken from the vendor documentation listed in Sources. Where a *verify* cell names vibe-code, the evidence is in `docs/reference/vibe-code/`.

| Trait need | Claude Code | Codex | ACP agents (deferred, not tested) |
| --- | --- | --- | --- |
| Process | `claude -p --input-format stream-json --output-format stream-json --verbose`, kept open | `codex app-server`, JSON-RPC over stdio | The agent's ACP command, such as `gemini --acp`, JSON-RPC over stdio |
| Start | First user message line on stdin. The driver makes the session UUID and passes `--session-id`. The init event comes only after the first user message, and a long-lived process sends it again on each turn (#3). | `initialize`, `initialized`, then `thread/start` | `initialize`, then `session/new` with `cwd` and `mcpServers` |
| Resume | `--resume <session-id>` | `thread/resume` | `session/resume` if the agent advertises `sessionCapabilities.resume`. Otherwise `session/load` if it advertises `loadSession`. |
| List sessions | Scan the CLI's `.jsonl` transcript files. `--resume` accepts a session ID or a transcript path. | `thread/list` | `session/list` where offered. Otherwise paste an ID. |
| Prompt | One JSON user message per line on stdin | `turn/start` with `threadId` and `input` | `session/prompt` |
| Steer | A further user message while a turn runs. *verify semantics* | `turn/steer` | Unsupported. Queue instead. |
| Interrupt | SIGINT, or the SDK's interrupt control request. Feature-detect from `capabilities` in the `system/init` event. *verify* | `turn/interrupt` | `session/cancel` |
| Compact | Send `/compact <what to keep>` as a user message. *verify*: vibe-code recorded that `/compact` piped to `claude -p` is treated as an ordinary user message and does nothing. If that is also true for stream-json input, the driver reports `compact: false` and uses restart with handoff (section 8.5). | `thread/compact/start` | Send the agent's own compact command if it lists one. Otherwise Unsupported. |
| Model and effort | Launch flags at start. On a live session, `/model <name>` and `/effort <level>` sent as a prompt. | `model` on `thread/start`, `effort` on `turn/start`. `model/list` returns each model's effort options. | Session config options where the agent exposes them. Otherwise launch settings. |
| Bus tools | `--mcp-config <json>` | Codex MCP server config. Per-thread override *verify*. | `mcpServers` in `session/new`. Over HTTP only if the agent advertises `mcpCapabilities.http`. Otherwise through the stdio proxy in section 9. |
| Protocol card | `--append-system-prompt` | First turn, or thread instructions. *verify* | `systemPrompt` in `session/new` if the agent advertises it. Otherwise the first turn. |
| Permission requests | `--permission-mode` sets the baseline. `--permission-prompt-tool` points at a bus tool that blocks until the user answers. | Approval requests sent from server to client on the JSON-RPC stream | `session/request_permission` |
| Context usage | Usage fields in result events | Token usage notifications. *verify name* | Where the agent reports it |
| Subscription route | The `account` object in the reply to the `initialize` control request. `claude auth status --json` with no turn (#32). | `account/read`: `account.type` (#32). | No signal is known. M0 must find one. *verify* |

Known from vibe-code, to confirm. Each item is a *verify* for M0. See `docs/reference/vibe-code/`.

- Claude prompts go on stdin, never in argv. A variadic flag such as `--tools` can take a positional prompt as one of its values.
- The caller mints the Claude session UUID and passes it with `--session-id`. Confirmed by #3, with one correction: an ID is spent when the CLI creates the transcript file, not on the first attempt. After that, use `--resume` with the same ID.
- Judge a Claude turn by the result envelope, not by the exit code. Read `is_error` before `subtype`: a turn with no login has `"subtype":"success"` and `"is_error":true` (#3). Some failures have no `result` event: they are one line on stderr and exit code 1.
- Context occupancy comes from the usage of the last assistant message, not from the result totals. The result totals are a sum of every request in the turn.
- `codex exec resume` does not inherit model, effort, working directory or sandbox. Check whether `thread/resume` does.
- `codex app-server` needs `clientInfo` in `initialize`. It uses newline-delimited JSON with no `jsonrpc` member.

If the raw Claude stream protocol cannot interrupt or change model reliably, the fallback is a small Node sidecar that wraps the official Claude Agent SDK and speaks a JSONL protocol the `ClaudeDriver` defines. The trait does not change.

M0 decides the shape of each driver. There are three candidate shapes for the Claude driver and two for the Codex driver:

- A long-lived process, as in the table. This is the default of this PRD.
- One process per turn, resumed by session ID: `claude -p --resume <id>` or `codex exec resume <id>`. vibe-code proves this shape: it runs every turn this way. A delivery maps to a spawn. This shape loses steering and graceful interrupt.
- For Claude only, the Node sidecar on the Claude Agent SDK.

An option is acceptable only if M0 proves that it runs on the subscription login.

Do not launch Claude with `--bare`. Bare mode does not use the subscription login. Without it, a headless session loads the project's hooks, `CLAUDE.md` and `.mcp.json` as an interactive session would, which is what an adopted session expects.

### 6.3 Models and effort

- Effort is one normalized setting in the app: `low`, `medium`, `high`, `max`. Each driver maps it to the provider's own values. The UI offers only the levels in `capabilities().effort_levels` for the chosen model.
- Model lists come from the provider at runtime where it offers one, such as Codex `model/list`. For the others the list lives in an editable `providers.json` in the app data directory, never in Rust source, because model names change often. The Claude model list can possibly be read from the CLI with an `initialize` control request (*verify*, `docs/reference/vibe-code/claude-code.md` section 8). If that is true, Claude needs no hand-kept list.
- `providers.json` also holds each provider's executable name and default arguments.

### 6.4 Permission presets

| Preset | Meaning | Driver mapping |
| --- | --- | --- |
| Ask | Every file edit and command asks the user. | Provider default with requests routed to the approvals tray. |
| Edit in worktree | Edits inside the agent's working directory are allowed. Commands and anything outside ask. | Provider's accept-edits or workspace-write mode. |
| Full auto | Nothing asks. The agent runs with the safety checks of its CLI off. | Provider's bypass mode. The UI shows a warning badge on the agent. |

Full auto must be available for each agent. The owner decided this on 2026-12-03. It is the mode that vibe-code uses for its implementer. The tested mapping (`docs/drivers.md`, "Permissions (#7)" and "Permissions (#12)"):

| Preset | Claude Code | Codex (`codex app-server`) |
| --- | --- | --- |
| Ask | `--permission-mode default` and a permission route | `approvalPolicy: "untrusted"`, sandbox `read-only` |
| Edit in worktree | `--permission-mode acceptEdits` and a permission route | `approvalPolicy: "on-request"`, sandbox `workspace-write` |
| Full auto | `--permission-mode bypassPermissions`. `--dangerously-skip-permissions` is the short form of the same mode (from the vendor documentation, not run in a spike). | `approvalPolicy: "never"`, sandbox `danger-full-access`. On `codex exec` the flag is `--dangerously-bypass-approvals-and-sandbox` (not run in a spike). |

- The mode is not stored in the session of either CLI. The driver sends it on each start and each resume.
- Full auto does not change the MCP isolation. An agent on Full auto still reaches only the bus MCP server (`--strict-mcp-config` for Claude Code).
- Full auto does not change the worktree or the working directory. On this preset nothing stops a write outside them.
- "Edit in worktree" is not the same on the two CLIs. Claude Code asks before most commands. Codex runs commands in the working directory with no request, and the sandbox is the limit. Issue #22 owns the wording.

### 6.5 External members

An external member is an agent the app cannot or should not drive: a CLI with no driver, or a session the user wants to keep in a terminal.

- The user clicks Add agent, then External. The app shows an MCP server URL containing a fresh member token and the one-line command to add it to common CLIs.
- The agent gets the same bus tools plus `wait_for_messages`, which blocks for up to 100 seconds and returns `NO_MESSAGES` if nothing arrived. This is the only place polling remains.
- External members have no state light, no context meter, no compaction and no permission tray. They are shown with an External badge. Messages to them stay pending until they call `read` or `wait_for_messages`.

## 7. Messaging and routing

Every message is stored once in its room's log and is visible to every member. Routing decides only who gets a turn started because of it.

### 7.1 Message fields

| Field | Type | Meaning |
| --- | --- | --- |
| `room_id`, `seq` | id, integer | `seq` increases by one per message within a room and defines order. |
| `from` | member | Set by the hub from the connection's token. Never supplied by the sender. |
| `to` | list of members | May be empty. `@all` is expanded by the hub. |
| `kind` | enum | `message`, `task`, `result`, `question`, `fyi`, `system`. |
| `body` | markdown text | Capped at 32 KB. Larger content goes in a file and the message names the path. |
| `reply_to` | seq, optional | The message this answers. |
| `depth` | integer | 0 for human messages. A message sent during a turn gets the highest depth among that turn's input messages, plus one. |
| `urgent` | boolean | Human only. Requests steering into a running turn. |

### 7.2 Routing rules

The hub applies the first rule that matches.

1. Room is closed: reject the send with an error.
2. `kind` is `fyi`, or the sender is the moderator and `to` is empty: store only. No deliveries.
3. `to` is not empty: create one delivery per named recipient. `@all` is accepted only from the human or the moderator and expands to every agent except the sender.
4. `to` is empty and the room has a moderator: create one delivery to the moderator, flagged `needs_routing`.
5. `to` is empty and there is no moderator: flag the message Needs routing for the human. No agent turn starts.

A sender never receives its own message. While a room is paused, deliveries are created but held.

### 7.3 What the moderator does with a flagged message

The moderator's turn input lists each message that needs routing. For each one it calls exactly one of:

- `route(seq, to, note)`: the hub creates deliveries of the original message to those members and shows the note to them.
- `send(..., reply_to = seq)`: the moderator answers it itself.
- `dismiss(seq, reason)`: no one else needs it.

The decision is stored and shown in the timeline under the message. If the moderator's turn ends with a flagged message undecided, the hub re-flags it once on the moderator's next turn. After 5 minutes undecided it is flagged for the human.

The moderator is not given a turn for messages other members address to each other. It can read them with `read_log` when it needs to. This keeps its context from filling with traffic it does not act on.

### 7.4 Delivery lifecycle

| State | Meaning | Next |
| --- | --- | --- |
| `pending` | Waiting for the recipient to be idle, or for the room to be unpaused. | `in_turn` when the supervisor starts a turn containing it. |
| `in_turn` | Included in the input of a turn that is running. | `done` on `TurnCompleted`. Back to `pending` if the process exits or the app restarts mid-turn. |
| `done` | The turn that carried it completed. | Final. |
| `failed` | Returned to `pending` 3 times without a completed turn. | The human is notified and can retry. |

When a member is idle and has pending deliveries, the supervisor puts all of them into one turn. When the member is busy they wait, except that an `urgent` message is steered into the running turn if the driver supports it. Because the app starts the turn, agents the app drives never call a read or acknowledge tool.

The turn input uses this exact shape, so agents learn one format:

```
[room: billing-refactor] 2 new messages for you (reviewer).

#41 from impl, task, reply to #38:
<body>

#43 from fixer, routed to you by lead ("you own correctness"):
<body>

Reply with the send tool. If no reply is needed, end your turn without sending.
```

A line listing the current roster is added to the header only when the roster has changed since that agent's last turn.

### 7.5 Guardrails

All limits are per room, editable in room settings, with these defaults.

| Guardrail | Default | Effect when hit |
| --- | --- | --- |
| Depth cap | 12 | A deeper message is stored but not delivered. The human sees Continue, which delivers it and resets depth to 0. |
| Turns per agent per hour | 30 | Further deliveries to that agent are held and the human is notified. |
| Concurrent turns per room | 3 | Further turns wait until a running one completes. |
| Room turn budget | Off | When set and reached, the room pauses. |
| Duplicate send | 60 seconds | The same body from the same sender to the same recipients is rejected with a tool error. |
| Undecided routing | 5 minutes | The message is flagged for the human. |
| Quiet room | All agents idle, nothing pending | The room shows Quiet and optionally raises a desktop notification. |
| Closing | Human confirms | The moderator's `close_room` posts a proposal. The room closes when the human accepts. |

The protocol card tells agents not to send acknowledgements or thanks, to use `fyi` for status, and to end a turn without sending when no reply is needed. The guardrails exist for when they do not comply.

## 8. Agent lifecycle and context

The supervisor runs one state machine per agent and is the only code that calls a driver.

### 8.1 Member states

| State | Meaning | Leaves when |
| --- | --- | --- |
| `starting` | Process spawned, session being created or resumed. | First turn completes, to `idle`. Failure, to `error`. |
| `idle` | Waiting. No turn running. | A delivery is pending, to `running`. Compaction is due, to `compacting`. |
| `running` | A turn is in progress. | `TurnCompleted`, to `idle`. A permission request, to `needs_approval`. |
| `needs_approval` | Blocked on the human's answer. | The human answers, back to `running`. |
| `compacting` | Compaction or handoff in progress. | Done, to `idle`. |
| `held` | Deliveries withheld by a guardrail, a rate limit or a room pause. | The condition clears, to `idle`. |
| `error` | Process exited or the driver failed. | Auto-resume succeeds, to `idle`. Otherwise waits for the user. |
| `stopped` | Removed from the room, or the room is closed. | Room reopened, to `starting`. |

### 8.2 Start sequence

1. Create the worktree if enabled. An adopted session keeps its original working directory and gets no worktree.
2. Build the `LaunchConfig` and call `start` or `resume`.
3. Send the first turn: protocol card, room brief, the agent's own prompt, and for a late joiner the catch-up. Where the driver can append to the system prompt, the card goes there instead and survives compaction.
4. On `TurnCompleted` the member is `idle` and shows Ready.

### 8.3 The protocol card

This text is the contract between the app and every agent. Keep it in one template file.

```
You are "{name}", the {role} in the room "{room}".
Other members: {roster with roles}. The human is "{human}".
You talk to them only through the bus tools:
- send(to, body, kind, reply_to): "to" is a list of member names. Leave it
  empty only when you do not know who should get it; it will be routed.
- members(): the current roster.
- read_log(since_seq, limit): earlier room messages.
Rules:
1. Address a specific member whenever you can.
2. Do not send acknowledgements or thanks. If no reply is needed, end your turn.
3. Use kind "fyi" for status that needs no action.
4. New messages arrive as your next input. Never poll or wait for them.
5. Work only inside {cwd}. Commit your work and cite commit hashes.
6. If you are blocked, send a "question" to whoever can unblock you.
```

The moderator's card adds:

```
You are the moderator. Messages nobody addressed come to you marked
"needs routing". For each one call route, answer it with send, or dismiss.
Assign work with kind "task". When the room's goal is met, call close_room
with a summary.
```

### 8.4 Compaction

- **Triggers.** The Compact button. An automatic threshold, default 75% of the context window, editable per agent. The moderator's `request_compact`. Claude Code and Codex also compact on their own in headless mode. The app's threshold exists so that compaction happens at an idle moment, with the app's keep-instructions, before the provider's own trigger.
- **Timing.** A request is recorded and runs when the agent is next `idle`. A running turn is never interrupted to compact.
- **Procedure.** Set `compacting`. Call `compact(keep)`, where `keep` is the user's text plus the default: name and role, room rules, current task, open questions, commit hashes. Wait for completion. Mark the card for re-injection unless it lives in the system prompt. Post a system event with before and after token counts.
- **Re-injection.** The card is prepended to the agent's next turn input. It does not start a turn of its own.
- **Provider-initiated compaction.** When a driver reports a compaction the supervisor did not request, the card is marked for re-injection the same way.
- **Unsupported.** If `capabilities().compact` is false, the button reads Restart with handoff.
- Deliveries that arrive during compaction stay `pending`.

### 8.5 Restart with handoff

This works for every provider and is the recommended policy for the moderator, whose context fills fastest.

1. The supervisor sends one turn asking for a handoff note: current task, state of the work, decisions made, open items, relevant files and commits.
2. The note is stored.
3. The session is shut down and a new one started with the same config. The old session ID is kept in history.
4. The first turn is the card, the brief, the agent's prompt and the note, plus the seq from which `read_log` has the rest.

Each agent has a context policy setting: `compact`, `restart`, or `manual`. Default `compact` for workers and `restart` for the moderator.

### 8.6 Failures

- Unexpected process exit: one automatic `resume` of the same session. If that fails the member shows the error with Retry and Start fresh.
- Provider rate limit: the member goes to `held`, shows the reset time when the provider gives one, and retries after it.
- A turn running longer than 30 minutes with no events raises a warning on the member. It is not killed automatically.

### 8.7 Worktrees

- Created with `git worktree add <path> -b agentrooms/<room>/<member>` from the room's base branch.
- Removing an agent leaves the worktree. The UI offers Delete worktree and asks for confirmation when it has uncommitted changes.
- Merging is the user's job in v1. The room view shows each agent's branch name and commits ahead of base.

## 9. Bus tools

Agents reach the room through one MCP server named `room`, served by the app at `http://127.0.0.1:<port>/mcp/<member-token>`. The token decides the room, the member and which tools are listed.

| Tool | Listed for | Parameters | Behaviour |
| --- | --- | --- | --- |
| `send` | Everyone | `to: string[]`, `body: string`, `kind?: string`, `reply_to?: int` | Stores the message and routes it per section 7.2. Returns `{seq}`. |
| `members` | Everyone | none | Returns each member's name, role, kind, provider and state. |
| `read_log` | Everyone | `since_seq?: int`, `limit?: int` (default 20, max 100), `from?: string` | Returns room messages in order. Read-only. |
| `route` | Moderator | `seq: int`, `to: string[]`, `note?: string` | Delivers an unaddressed message to the named members. |
| `dismiss` | Moderator | `seq: int`, `reason: string` | Marks an unaddressed message as needing no recipient. |
| `request_compact` | Moderator | `member: string` | Queues compaction or restart for that member per its context policy. |
| `close_room` | Moderator | `summary: string` | Posts a close proposal for the human to accept. |
| `read` | External members | none | Returns that member's pending deliveries. |
| `ack` | External members | `seqs: int[]` | Marks those deliveries done. |
| `wait_for_messages` | External members | `timeout_s?: int` (max 100) | Blocks until a delivery is pending, then returns it as `read` does. Returns `NO_MESSAGES` on timeout. |
| `permission_prompt` | Claude driver only | As the Claude CLI defines for its permission prompt tool | Blocks until the human answers in the approvals tray, then returns the allow or deny payload. |

Requirements:

- Tokens are 32 random bytes, stored hashed, and revoked when the member is removed or the room closes.
- Tool errors are short and actionable, for example `unknown member "reviwer"; members are: lead, impl, reviewer`.
- `send` rejects an empty body, a body over 32 KB, a recipient not in the room, and a duplicate within the window in section 7.5.
- Every tool call is recorded with member, tool, arguments and result status, and is visible in that agent's transcript.

The app binary also runs as a stdio MCP proxy, `agentrooms bus-proxy <url>`, which forwards to the HTTP bus. Drivers use it for any agent that accepts only stdio MCP servers. ACP requires agents to support stdio and makes HTTP optional.

## 10. Data model

One SQLite file in the app data directory holds everything. This schema is the starting point for the first migration.

```sql
CREATE TABLE rooms (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,
  brief         TEXT NOT NULL DEFAULT '',
  repo_path     TEXT,
  base_branch   TEXT,
  state         TEXT NOT NULL,          -- running | paused | closed
  settings_json TEXT NOT NULL,          -- guardrail limits
  next_seq      INTEGER NOT NULL DEFAULT 1,
  created_at    INTEGER NOT NULL
);

CREATE TABLE members (
  id                TEXT PRIMARY KEY,
  room_id           TEXT NOT NULL REFERENCES rooms(id),
  name              TEXT NOT NULL,
  kind              TEXT NOT NULL,      -- agent | human | external
  role              TEXT NOT NULL,
  is_moderator      INTEGER NOT NULL DEFAULT 0,
  provider          TEXT,               -- key into providers.json
  model             TEXT,
  effort            TEXT,               -- low | medium | high | max
  prompt            TEXT NOT NULL DEFAULT '',
  permission_preset TEXT,               -- ask | edit_worktree | full_auto
  launch_env        TEXT,               -- native (the only value in v1)
  cwd               TEXT,
  worktree_path     TEXT,
  branch            TEXT,
  context_policy    TEXT,               -- compact | restart | manual
  compact_threshold REAL,
  state             TEXT NOT NULL,
  token_hash        TEXT,
  card_reinject_due INTEGER NOT NULL DEFAULT 0,
  joined_seq        INTEGER NOT NULL,
  removed_at        INTEGER,
  UNIQUE (room_id, name)
);
CREATE UNIQUE INDEX one_moderator ON members(room_id)
  WHERE is_moderator = 1 AND removed_at IS NULL;

CREATE TABLE sessions (
  id                TEXT PRIMARY KEY,
  member_id         TEXT NOT NULL REFERENCES members(id),
  vendor_session_id TEXT NOT NULL,
  origin            TEXT NOT NULL,      -- started | adopted | restarted
  handoff_note      TEXT,
  started_at        INTEGER NOT NULL,
  ended_at          INTEGER
);

CREATE TABLE messages (
  room_id       TEXT NOT NULL REFERENCES rooms(id),
  seq           INTEGER NOT NULL,
  from_member   TEXT NOT NULL REFERENCES members(id),
  to_json       TEXT NOT NULL,          -- member ids as addressed
  kind          TEXT NOT NULL,
  body          TEXT NOT NULL,
  reply_to      INTEGER,
  depth         INTEGER NOT NULL,
  urgent        INTEGER NOT NULL DEFAULT 0,
  routing_state TEXT NOT NULL,          -- addressed | needs_routing | routed | dismissed | stored_only
  sent_in_turn  TEXT,
  created_at    INTEGER NOT NULL,
  PRIMARY KEY (room_id, seq)
);

CREATE TABLE deliveries (
  room_id       TEXT NOT NULL,
  seq           INTEGER NOT NULL,
  recipient     TEXT NOT NULL REFERENCES members(id),
  state         TEXT NOT NULL,          -- pending | in_turn | done | failed
  needs_routing INTEGER NOT NULL DEFAULT 0,
  routed_by     TEXT,
  route_note    TEXT,
  attempts      INTEGER NOT NULL DEFAULT 0,
  turn_id       TEXT,
  PRIMARY KEY (room_id, seq, recipient)
);
CREATE INDEX deliveries_by_recipient ON deliveries(recipient, state);

CREATE TABLE routing_decisions (
  room_id    TEXT NOT NULL,
  seq        INTEGER NOT NULL,
  decided_by TEXT NOT NULL,
  action     TEXT NOT NULL,             -- route | reply | dismiss
  to_json    TEXT,
  note       TEXT,
  decided_at INTEGER NOT NULL,
  PRIMARY KEY (room_id, seq)
);

CREATE TABLE turns (
  id             TEXT PRIMARY KEY,
  member_id      TEXT NOT NULL REFERENCES members(id),
  session_id     TEXT NOT NULL REFERENCES sessions(id),
  trigger        TEXT NOT NULL,         -- start | delivery | compact | handoff | human
  state          TEXT NOT NULL,         -- running | completed | interrupted | failed
  input          TEXT NOT NULL,
  context_tokens INTEGER,
  context_window INTEGER,
  input_tokens   INTEGER,
  output_tokens  INTEGER,
  started_at     INTEGER NOT NULL,
  ended_at       INTEGER
);

CREATE TABLE turn_events (              -- the agent's transcript
  turn_id      TEXT NOT NULL REFERENCES turns(id),
  idx          INTEGER NOT NULL,
  type         TEXT NOT NULL,           -- text | tool_call | tool_result | error
  payload_json TEXT NOT NULL,
  PRIMARY KEY (turn_id, idx)
);

CREATE TABLE approvals (
  id          TEXT PRIMARY KEY,
  member_id   TEXT NOT NULL REFERENCES members(id),
  turn_id     TEXT,
  tool        TEXT NOT NULL,
  input_json  TEXT NOT NULL,
  state       TEXT NOT NULL,            -- open | allowed | denied
  remember    INTEGER NOT NULL DEFAULT 0,
  reason      TEXT,
  created_at  INTEGER NOT NULL,
  answered_at INTEGER
);

CREATE TABLE room_events (              -- joins, leaves, compactions, pauses, guardrail hits
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  room_id      TEXT NOT NULL REFERENCES rooms(id),
  at_seq       INTEGER NOT NULL,        -- where it sits in the timeline
  type         TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  created_at   INTEGER NOT NULL
);

CREATE TABLE templates (
  id        TEXT PRIMARY KEY,
  name      TEXT NOT NULL UNIQUE,
  spec_json TEXT NOT NULL               -- brief, guardrails, agent list
);
```

Notes:

- The human is a `members` row with kind `human` in every room.
- Text deltas are coalesced into one `text` event per contiguous block before they are written. Do not store one row per token.
- `rooms.next_seq` is read and incremented in the same transaction that inserts the message.
- A room template's `spec_json` and the New room form share one TypeScript and one Rust type.

## 11. UI

The main window has three columns: rooms on the left, the selected room's timeline in the centre, its members on the right. An agent's transcript opens as a drawer over the right side. Approvals are global.

### 11.1 Rooms sidebar

- One row per room: name, state (Running, Paused, Quiet, Closed), unread count, and a badge when an agent in it needs approval or a message needs routing.
- Buttons: New room, Templates, Settings.

### 11.2 Room timeline

- Messages in `seq` order. Each shows sender, role, recipients, kind, body rendered as markdown, and a link to the message it replies to.
- A routed message shows the decision beneath it, for example "lead routed this to reviewer: you own correctness".
- A message waiting for routing shows Needs routing. In a room with no moderator the human can pick recipients there.
- `fyi` messages are shown muted.
- Room events appear inline: joined, left, compacted with before and after sizes, restarted, paused, guardrail hit. A depth-cap event carries the Continue button.
- Filters: by member and by kind.

### 11.3 Composer

- `@` autocompletes member names and `@all`.
- Kind selector, default `message`. Urgent toggle.
- Enter sends. Shift+Enter adds a line.

### 11.4 Members panel

Each agent is a card showing name, role, provider, model, effort, state, context meter, pending deliveries, branch and commits ahead of base. The context meter shows percent and tokens, or "not reported" when the driver cannot supply it.

Card actions: Open transcript, Stop turn, Compact, Restart with handoff, Hold, Edit, Remove. Actions the driver does not support are hidden.

Panel actions: Add agent, Pause or Resume room, Close room, Room settings, Save as template.

### 11.5 Agent transcript drawer

- Read-only live view of one agent's turns: the turn input collapsed, streamed text, tool calls with collapsed input and result, and token usage per turn.
- Bus tool calls are visually distinct from the agent's other tools.
- A Message this agent button pre-fills the composer with its name.

### 11.6 Agent form

The same form is used in the New room wizard, Add agent and Edit. Add agent has three tabs: New agent, Existing session, External.

| Field | Control | Rules |
| --- | --- | --- |
| Name | Text | Unique in the room. Lowercase letters, digits and hyphens. At most 24 characters. Not editable after creation. |
| Role | Select with free text | Presets: moderator, implementer, reviewer, tester, researcher. A preset fills a default prompt. |
| Moderator | Toggle | At most one per room. Turning it on for one agent turns it off for the other after confirmation. |
| Provider | Select | From `providers.json`. Each shows Installed, Not found or Not logged in. |
| Model | Select | From the provider at runtime where possible, otherwise from `providers.json`. |
| Effort | Segmented control | Only the levels the chosen model supports. |
| Prompt | Multi-line text | Appended after the protocol card and brief. |
| Permission preset | Select | Ask, Edit in worktree, Full auto. |
| Worktree | Toggle | Disabled when the room has no repo path. Off and locked for adopted sessions. |
| Context policy | Select and percent | Compact, Restart or Manual, with the threshold. |

Editing model or effort on a running agent applies at its next turn where the driver supports a live change. Otherwise the form says a restart with handoff is required and offers it.

### 11.7 Approvals tray

- A global button with a count. Each request shows room, agent, tool, the exact input, and working directory.
- Actions: Allow once, Always allow for this agent, Deny with a reason.
- Keyboard: A allows, D denies, arrow keys move between requests.

### 11.8 Settings

- Providers: detected path, version, login status and, beside it, the route in use (subscription or API key), with a Test button that runs a trivial headless prompt.
- Defaults for new agents: permission preset, context policy.
- Notifications: approval needed, room quiet, guardrail hit, agent error.
- Data: location of the database, and Export room as Markdown or JSON.

## 12. Security and privacy

The app runs code-writing agents with the user's own permissions, so the requirements here are about containment and about not adding new exposure.

- **Local only.** The bus server binds to loopback on a random port. A request with an unknown token gets a 404. No CORS headers are sent.
- **Identity.** `from` is always derived from the token. No tool accepts a sender name.
- **Messages are untrusted input.** An agent that read a hostile web page or file can pass instructions to others through the room. Every message in a turn input is labelled with its sender, and human messages are labelled as the human's. An agent's permission preset is never changed by a message.
- **Full auto is visible.** An agent on Full auto carries a warning badge in the members panel and the timeline.
- **Rendering.** Agent markdown is sanitized. Raw HTML is dropped, remote images are not loaded, and links open in the system browser after a confirmation.
- **Tauri hardening.** A strict content security policy, and only the Tauri capabilities the UI uses.
- **Credentials.** The app stores none and does not log the environment it passes to child processes.
- **Data at rest.** Transcripts can contain source code and secrets. They stay in the local database. Delete room removes all its rows. Export is an explicit user action.
- **Logs.** Rotating log files in the app data directory. Message bodies and tool inputs are logged only at debug level.

## 13. Milestones

Build in this order. Each milestone ends in something the owner can run, and none starts until the one before it meets its acceptance test.

| Milestone | Scope | Done when |
| --- | --- | --- |
| M0 Spikes | Throwaway Rust binaries, run on macOS only, that drive Claude Code and Codex headlessly. | For each CLI: start a session, run two turns, stream text, call a tool on a local MCP server, kill the process and resume by ID, compact, complete one permission round trip, and read context usage. Every *verify* in section 6.2 is replaced by a tested answer, and the Claude raw-protocol or sidecar choice is made. The process cleanup mechanism in section 5 is tested: no agent process survives a kill of its parent. Every spike runs on the subscription login with no API key in the environment, and records the evidence of the route used. |
| M1 Core loop | Tauri shell, store, hub, supervisor, `FakeDriver`, `ClaudeDriver`, `CodexDriver`, bus tools `send`, `members`, `read_log`. One room. Timeline, composer, member cards with state. Addressed messages only. | The human creates a room with one Claude and one Codex agent and posts a task. The agents complete three review and fix round trips with no further input. Killing the app mid-turn and relaunching resumes the room with no message lost. |
| M2 Rooms | Several rooms in parallel. New room wizard and templates. Add and remove agents in a running room. Moderator role, routing tools and guardrails. Pause, close, reopen. Worktrees. | Two rooms with 5 and 3 agents run at once. An unaddressed message is routed by the moderator and the decision shows in the timeline. A pair of agents prompted to reply forever is stopped by the depth cap. An agent added mid-room gets its catch-up and answers when addressed. |
| M3 Sessions and context | Adopt existing sessions. Permission presets and approvals tray. Context meter, manual and automatic compaction, card re-injection, restart with handoff. Editing model and effort. Failure handling. | A Claude session and a Codex session begun in terminals are adopted and each correctly answers a question about its earlier work. After Compact, an agent's context is smaller and it still states its name, role and the room rules. An approval request blocks only its own agent. |
| M4 Breadth | `providers.json`. External members. Export, settings, provider detection, notifications, installer. | An agent in a terminal joins from a pasted URL and exchanges messages with the room. |

### Test requirements

- A scripted `FakeDriver` makes hub and supervisor tests deterministic. No unit test may need a real CLI.
- Every routing rule in section 7.2 and every guardrail in section 7.5 has a unit test.
- A property test covers interleaved sends, turn completions and simulated crashes: `seq` has no gaps, and every delivery ends `done` or `failed`.
- Tests against real CLIs run only when `AGENTROOMS_LIVE_TESTS=1`.
- For each tested CLI version, the repo holds recorded output of the real CLI. Tests replay it through the driver parsers. A person records these fixtures by hand. CI never records them.
- At startup, the app checks that the `--help` output of the installed CLI declares each flag that a driver passes. This check is used in place of version floors.

### Instructions to the implementing agent

- Keep provider names out of `hub/` and `supervisor/`. Anything provider-specific belongs in `drivers/` or `providers.json`.
- When a vendor protocol differs from section 6.2, follow the vendor's current documentation and record the difference in `docs/drivers.md`.
- Stop and ask the owner about anything in the open questions of section 2 before building on an assumption.

## 14. Risks

The design depends on three vendor protocols that change often, so the largest risks are settled by the M0 spikes before any product code is written.

| Risk | Why it matters | Mitigation |
| --- | --- | --- |
| Vendor protocols change | A CLI update can break a driver. | Record the CLI versions each driver was tested with. Check the installed version at provider detection and warn on an untested one. Keep all protocol code inside `drivers/`. |
| Claude's raw stream protocol is not enough | Interrupt and steering may need the SDK's control channel. | Decide in M0. The fallback is the Node sidecar in section 6.2. The baseline is one process per turn, which vibe-code proves, but it loses steering and graceful interrupt. |
| The terminal copy of an adopted session is still open | Two processes on one session diverge. | The confirmation step in F3. Where the provider exposes it, check for a running process on that session first. |
| Shared rate limits | Several agents on one subscription login drain one allowance. | The concurrent-turn limit in section 7.5 and the `held` state. |
| Context usage is not reported uniformly | The automatic threshold needs a number. | Automatic compaction runs only where the driver reports usage. Elsewhere the control is manual. |
| The moderator routes badly | Work goes to the wrong agent or to too many. | Every decision is visible and the human can re-route. Rooms can run with no moderator. |
| Terms of use | A vendor may restrict driving its CLI from another app on a subscription. Under the subscription requirement there is no API-key fallback, so a restriction blocks that provider. | Owner confirms per vendor and decides before M1. Section 2. |
| A turn is billed to an API key without the user knowing | Claude Code and `codex exec` use a key in place of the login when one is set. A key in the user's shell changes who pays. | Strip the key variables from agent processes, run a positive route check, and show the route in the UI. Section 5. |
| The app cannot find the CLIs or the login when started from Finder | A GUI app does not have the user's `PATH` or shell variables. On macOS the login can be in the Keychain. | Read the login-shell environment at start. Test from a real app bundle, not from a terminal. Section 5. |
| Orphaned processes | A crash could leave agents running and editing files. | Kill each agent's process group on exit, and run a startup sweep for child processes recorded in the database. The mechanism is a *verify* for M0. Section 5. |

## Sources

Protocol details in section 6 were checked against these pages on 3 December 2026. Only the first 100,000 characters of the Codex page were read.

- [Codex app-server](https://learn.chatgpt.com/docs/app-server): `thread/start`, `thread/resume`, `thread/list`, `turn/start`, `turn/steer`, `turn/interrupt`, `thread/compact/start`, `model/list`.
- [Claude Code: run programmatically](https://code.claude.com/docs/en/headless): `-p`, stream-json output, `--resume`, `--append-system-prompt`, `--mcp-config`, permission modes, bare mode, `/model` and `/effort` in headless mode, automatic compaction.
- [Agent Client Protocol: session setup](https://agentclientprotocol.com/protocol/session-setup): `session/new`, `session/load`, `session/resume`, MCP transports and the capabilities that gate them.

Internal source, to be confirmed in M0:

- `docs/reference/vibe-code/`: findings from the owner's earlier app, vibe-code, at commit `1cf7236`. They are evidence, some measured on older CLI versions. They are not tested facts for this app.

Read as search excerpts only, to be confirmed in M0:

- [Claude Agent SDK: slash commands](https://code.claude.com/docs/en/agent-sdk/slash-commands): sending `/compact` as a prompt.
- [Claude Agent SDK: streaming input](https://code.claude.com/docs/en/agent-sdk/streaming-vs-single-mode): multi-message sessions and interruption.
- [ACP agent list](https://zed.dev/acp): agents with native or adapter support.
