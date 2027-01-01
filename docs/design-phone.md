# Engineering design: the phone app and remote access (#486)

This document fixes the contracts for the epic #486: a phone app for Android and iPhone that controls the desktop app, and the part of the desktop app that lets a phone in ("remote access"). It adds to `docs/design.md`, to the designs of M2 to M5 and to `docs/design-agent-view.md`. They stay valid where this document does not change them. Section 22 names each earlier rule that changes.

The issue drafts are in `docs/design-phone-issues.md`. The app is part of `v0.2.0`. The same release has the wider "Always allow" rule (#499) and the room switch "Full auto for every agent" (#500). Section 16.2 and 16.3 say what they mean for the phone.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns.
- Each answer with the mark "(proposed)" is a recommendation of this design. The owner can change it. Build it as written, and tell the owner before you change it. Section 23 has the decisions that only the owner can make.
- The code facts of this repository were read at `develop`, commit `68c3055`. The facts of the owner's earlier app `vibe-code` were read in its code at commit `1cf7236` and in its `docs/agents/phone.md`. The vendor facts were read on 29 December 2026 (section 26). Nothing here was run on a phone, and no relay was contacted. Section 24 lists what is not verified.

## 1. Scope

| # | Requirement | Section |
| --- | --- | --- |
| P1 | The user reads and controls the rooms from a phone: chat, the view "Agents", approvals, decisions, the members | 4, 5, 14 |
| P2 | The first version includes the settings and the New room wizard (owner, 29 December 2026) | 5, 14, 15 |
| P3 | The phone connects from any network, with no account and no server of this project | 7, 10, 18 |
| P4 | Only a phone that the user paired at the computer gets in. No path in the app lets an agent pair a phone or turn on remote access. On macOS the OS also stops the programs of an agent. On Windows and Linux it does not (section 9.6) | 8, 9, 19 |
| P5 | The desktop app can stay on with no open window while remote access is on | 13 |
| P6 | No paid Apple account. Android gets an `.apk`. An iPhone user signs the `.ipa` with their own Apple ID; with a free one it lasts 7 days (owner, 29 December 2026) | 20 |

Out of scope for the first version: agents that run on the phone, several users with different rights, push notifications through a server, use with the computer asleep or off, the export on the phone, discovery on the local network with mDNS, a tablet layout, the app stores.

### 1.1 Terms

| Term | Meaning |
| --- | --- |
| Remote access | The part of the desktop app that accepts phones. It is off until the user turns it on |
| Computer | The machine that runs the desktop app. The text of the UI uses this word |
| Paired phone | A phone whose key is in the list of the computer |
| Bridge | The code in the desktop app that runs the calls of a phone and sends it the events |
| Surface | The list of the commands and the events, with the rule of each one for a phone |
| Relay | A server that passes encrypted packets between two devices that cannot reach each other directly |

A phone is not a member, and it is not an external member (PRD 6.5). It is a second screen of the human. A message from the phone is a message of the human.

## 2. Decisions (proposed)

| # | Question | Answer | Reason |
| --- | --- | --- | --- |
| R1 | One UI or two | One. The phone runs the React UI of `src/` with a narrow layout. Four modules are exchanged at build time (section 4.3) | Each later feature comes to the phone with no second build. `vibe-code` proved the way |
| R2 | Where the state is | In the desktop core only. The phone stores its key, its list of computers and its own settings, never a room, a message or a transcript | "The UI holds no source of truth" (`AGENTS.md`) |
| R3 | Transport | `iroh`: a connection to a public key, encrypted from end to end, with relays when no direct path exists | No port to open, no account, no server of this project |
| R4 | Streams | One stream for each call, one ordered stream for events, one control stream | A large answer does not hold up the events. `vibe-code` uses one stream for all, and there it does |
| R5 | Missed events | The phone reads again after each new connection. The computer keeps no list of missed events | The UI has this path today (`core://resync`). A list would need a size, an age and a proof |
| R6 | A change at a broken connection | Each change has a request ID. The computer never runs the same ID twice and never stops a change in the middle | A message that the user sends once must not arrive twice |
| R7 | What a phone can do | All that the desktop UI does, except pairing, remote settings, updates and what opens a panel on the computer (section 5) | The owner wants the settings and the wizard on the phone |
| R8 | Risky actions | The phone asks for Face ID, fingerprint or PIN. The table of section 16 is in one place in Rust | A lost, open phone must not start an agent on Full auto |
| R9 | Pairing | Only at the computer. The core shows the question itself in a panel of the OS, not in the webview, and no command can answer it. A paired phone can only take rights away: turn remote access off, remove another phone, remove itself (section 8.4) | No text in the webview and no command has a path to the answer. Section 9.6 names what the OS does not stop |
| R10 | The key of the computer | In the key store of the OS. This is the one exception to "the app stores no credentials" (section 9.3, owner decision 4) | A connection to a key needs a key that stays the same |
| R11 | Close of the window | While remote access is on, the app stays in the tray. While it is off, a close ends the app as today | A phone needs a running core. A user without remote access sees no change |
| R12 | Notifications | Only while the phone app is alive. No push server | A push needs a server and a paid Apple account |
| R13 | Local discovery (mDNS) | Not in `v0.2.0` | `iroh` uses raw multicast for it. An iPhone app needs a special permission from Apple for that, and it announces the computer on each network |
| R14 | Versions | A protocol number with a range for the transport, and the same minor version of the app on both sides for the UI (section 7.5) | The desktop app updates itself (#485) and the phone app does not, and the phone runs its own copy of the UI types |

## 3. What comes from `vibe-code`, and what is new

Read the named file before you write the part. Copy the idea and the tests, not the names. `vibe-code` is an app of the same owner, so the copy needs no licence text.

| Part | Source in `vibe-code` (`app/`) | Here |
| --- | --- | --- |
| Frames and limits | `remote/src/framing.rs`, `wire.rs`, `control.rs` | Copy the framing. New: the streams (section 7), the version range, the request ID |
| Dial, retry, reasons | `remote/src/client.rs` | Copy: the relay hint first, then the lookup; the wait from 1 s to 30 s; the reasons as an enum with one sentence each; a stop at a final reason |
| Pairing | `src-tauri/src/remote/pairing.rs`, `handshake.rs`, `mobile/src-tauri/src/pairing.rs` | Copy the state machine and the six digits. New: section 8.3 |
| Identity | `src-tauri/src/remote/identity.rs`, `store.rs`, `remote/src/identity.rs` | Copy: make a key only when the store says "none", never replace a key that cannot be read. New: the key check of the settings file |
| Bridge | `src-tauri/src/remote/bridge.rs`, `hub.rs` | Mostly new (section 6). Copy the idea of the reach table |
| Tray, start at login, stay awake | `src-tauri/src/{autostart,awake}.rs` | Copy, with the changes of section 13 |
| Phone app in Rust | `mobile/src-tauri/src/*` | Copy the parts: lock, device, key, link, mock computer |
| Phone screens | `src/phone/*` | Copy the flow, new code in the style of this UI |
| Scripts | `mobile/scripts/*`, `.github/workflows/mobile.yml` | Copy, with the corrections below |

Faults and limits of `vibe-code` that this design must not repeat:

| # | Fault | Rule here |
| --- | --- | --- |
| V1 | The events for the phone come from `listen_any`, which does not keep the order of the sends | One lock puts each event in the queue of the window and of each phone (section 6.2) |
| V2 | The queue of a phone has no limit | Bounded lanes (section 6.3) |
| V3 | Answers and events use one stream | Section 7.1 |
| V4 | A lost connection stops a call that runs. A stop in the middle of a change is not safe with our commands | Section 6.4 |
| V5 | A phone that lost its entry gets "already paired" and is stuck | A new pairing replaces the entry (section 8.3) |
| V6 | A phone can start and answer a pairing and change the remote settings. That needed much extra logic | Not possible here (section 5) |
| V7 | The protocol version must be equal | A range (section 7.5) |
| V8 | A crashed keychain service made remote access unusable until a restart; a failed start gave no log line | Retry failures that can pass, log each start result with no key data (section 9.4) |
| V9 | A slow first connection showed a blank screen | A screen "Connecting" with "Choose another computer" from the first frame |
| V10 | The mobile build broke at the release, because nothing built it earlier | The build runs before a tag (section 20.3) |
| V11 | `sign-apk.sh` read the text of `apksigner`, which changed in version 37 | Use the exit code only |
| V12 | The guide says that nobody learns the IP address of the computer. This is not complete: a device that dials the computer through a relay can receive its direct addresses before the app refuses it | An early filter, which spike S0 proved on loopback (section 8.5), and an honest text (section 19.3). The filter does not stop a relay that lies, or a device that reaches a direct address |
| V13 | The policy of the webview permits inline styles | Our strict policy on the phone too |
| V14 | Only one Android phone was used by hand. No person installed the `.ipa` on an iPhone. A change of the network, a restart and mobile data have no record | Section 21.4 makes them steps with a record |

## 4. Layout of the code

### 4.1 Three parts

```
src-tauri/
  Cargo.toml        gets [workspace] members = ["remote"]
  remote/           new crate `aichatrooms-remote`, used by the desktop app and by the phone app
    surface.snapshot.txt   the snapshot of section 7.5, one entry on each line
    src/wire.rs       frames, framing, limits, close codes, time limits, the version range
    src/surface.rs    the rule of each command and each event (section 5)
    src/pairing.rs    the QR text, the pairing frames, the six digits, the clean-up of a name
    src/identity.rs   the trait and the rule of a key store (load, make, never replace);
                      the store in memory with the feature `test-support`
    src/sample.rs     one sample of each frame and each constant, for the snapshot
    src/hex.rs        lowercase hex
    src/client.rs     dial, retry, call, events: the phone side
    src/paired.rs     the list of computers of a phone
    src/view.rs       the types that the UI sees (ts-rs)
  src/remote/       new module of the desktop app
    mod.rs            RemoteService: start, stop, the state for the UI
    settings.rs       remote.json and its check
    identity.rs       the key store of the OS
    endpoint.rs       the iroh endpoint, the filter or the check after the handshake (section 8.5)
    pairing.rs        the code and its pairing window, the question to the user
    bridge.rs         calls, the ledger
    phones.rs         the event lanes of each phone
  src/background/   new module: tray, close, start at login, stay awake
  src/commands/remote.rs, src/commands/folders.rs
mobile/
  src-tauri/        the phone app (a Tauri mobile app, its own Cargo.lock)
  scripts/          signing and the launch checks
src/
  core/transport.ts, core/platform.ts
  phone/            the screens that only the phone has
  features/remote/  the settings group "Remote access" of the desktop
```

- `aichatrooms-remote` has no Tauri type and no type of `ai_chatrooms`. It knows a command by its name and its arguments as JSON. The desktop crate depends on it. The phone crate depends only on it, never on the desktop crate.
- `mobile/src-tauri` is not in the workspace: its targets and its lock file are its own. A test with a small copy of this layout built both sides, and the build folder of the desktop stays `src-tauri/target`.
- `pnpm test:rust`, `lint:rust`, `fmt:rust` and `bindings` include the new crate (`--workspace`, or `-p` where a feature needs it). The name of each exported type stays unique over both crates.
- Built in issue 0.1: `[workspace] members = ["remote"]` comes after `[package]` in `src-tauri/Cargo.toml`, so the first `version =` line, which the release workflow reads, is still that of the app. Cargo builds and tests only the app package by default, so `tauri build`, `tauri dev` and `cargo run` do not change. `test:rust` adds `--workspace` unless its arguments name a package; `pnpm test:rust --test <name>` builds the test in the package that has it. `fmt:rust` uses `--all`. The crate repeats each version of the app crate and inherits nothing from the workspace, so that the phone crate can use it as a path dependency. A plain `cargo test` of the crate writes its bindings into `src-tauri/remote/bindings/`, which git ignores. In issue 0.1 the app has the crate only as a dev-dependency (for `tests/remote_surface.rs`, with the feature `test-support`); the first issue whose app code uses it (0.2) adds it to `[dependencies]`.

### 4.2 Rules for the new modules

- `hub/`, `supervisor/`, `drivers/`, `bus_mcp/`, `store/`, `worktree/`, `catalog/`, `export/` do not use `crate::remote`, `crate::background` or the crate `aichatrooms_remote`. `tests/architecture.rs` checks it. `remote/`, `src/remote/` and `src/background/` have no provider name. The crate `remote/` has no name of Tauri or of `ai_chatrooms` in its code, no such dependency, and the lint `unsafe_code = "forbid"`.
- `remote/` never writes to the store and never calls the hub or the supervisor. It calls the bodies of the commands (`commands::<name>_with(&Core, …)`), as the window does. `app_info` gets such a body too. The hold on new work of the updater is not in these bodies: before the bodies of `compact_member`, `restart_member`, `edit_member`, `retry_member`, `start_fresh` and `set_moderator`, the bridge reads `UpdateHold` and refuses with the text of `HubError::AppUpdating`, as the Tauri command wrappers do (`docs/design-updater.md`, section 7.1). `tests/architecture.rs` refuses each path `crate::store`, `crate::hub` and `crate::supervisor` in `src/remote/`. It also refuses each accessor of `Core` (each `pub fn` of `impl Core` that gives a reference, as a method, a field or a path), except those in its allow list `REMOTE_MAY_CALL`: `events()` (section 6.2), `data_dir()` (a path, for `remote.json`) and `fanout()` (the fan-out point, to which the bridge adds the lanes of each phone; section 6.2, phone issue 0.2). So `store()`, `hub()`, `supervisors()`, `processes()`, `bus()`, `providers()`, `git()`, `notices()`, `remote_access()` and each new accessor are refused. The hook of the phone notices does not need `notices()` in `src/remote/`: `state.rs` calls `core.notices().set_phone_notices(..)` with the hook of the bridge (section 17). A macro that builds the call from its parts is not found.
- Remote access starts after the core is ready. A failure of remote access never fails the start of the core.
- Each new process rule of `AGENTS.md` stays: this feature starts no program.

### 4.3 The UI seam

Today only `src/core/commands.ts`, `src/core/events.ts` and `src/features/agentView/api.ts` import Tauri. They move to one module, `src/core/transport.ts`:

```ts
export type Transport = {
  call<T>(command: string, args: Record<string, unknown>): Promise<T>;
  listen(event: string, handler: (payload: unknown) => void): Promise<() => void>;
};
```

The phone build exchanges four modules by name. The list is in `src/phone/modules.ts`, the Vite configuration reads it, and a test compares the list with the files and with this table:

| Module | Desktop | Phone |
| --- | --- | --- |
| `src/core/transport.ts` | `invoke(command)` | `invoke("remote_call", { command, args })` of the phone Rust, and its events |
| `src/core/platform.ts` | `form: "desktop"` | `form: "phone"`, and which actions exist |
| `src/boot.tsx` | The app | The phone screens (computers, pair, connecting, lock), then the app |
| `src/features/remote/entry.tsx` | The settings group "Remote access" | The settings group "This phone" |

`src/core/platform.ts` gives the surface to the UI: a button of a desktop-only command does not show on the phone. The table comes from Rust (a generated binding), so the UI and the bridge cannot differ.

**The data source (issue 0.1).** `pnpm bindings` also writes `src/bindings/RemoteSurface.json`: the JSON of `aichatrooms_remote::view::surface_view()` (type `SurfaceView`), one command on each line. The test `export_bindings_remote_surface_json` of the crate writes it in the same run as the `.ts` files, so `bindings:check` in CI fails when it differs from the Rust table. Issue 0.3 imports this file in `src/core/platform.ts` (it owns `tsconfig*.json`, and turns on `resolveJsonModule` for it). No command returns the table, and the phone build in a browser needs no core for it.

**Built in issue 0.3.**

- `src/core/transport.ts` exports `transport: Transport`, and the types `Transport`, `InvokeArgs` (`Record<string, unknown>`) and `UnlistenFn` (`() => void`). `commands.ts`, `events.ts` and `features/agentView/api.ts` use only it. `src/core/transport.test.ts` fails on a literal with `@tauri-apps/`, and on the name `__TAURI` (the globals of Tauri), in each other script file of `src/` that is not a test; the phone transport is the second allowed file. `src/phone/core/transport.test.ts` pins the call and the event names of the phone transport.
- `src/core/platform.ts` exports `platform: Platform` (`form`, `surface`, `canRun(command)`) and `SURFACE`. The desktop runs each command. The phone gives `canRun` true only for a command with `phone: true` in `RemoteSurface.json`. `src/main.tsx` writes `platform.form` to `data-form` on `<html>`, so each build sets its own form. `src/boot.tsx` exports `Boot`, and `src/features/remote/entry.tsx` exports `RemoteSettingsGroup` (empty until issues 2.2 and 4.1).
- The list of exchanged modules is in `src/phone/modules.ts`, and `vite.config.ts` reads it. The file imports nothing, so the Node configuration and the tests read the same list. A phone module has the path of its desktop module under `src/phone/` (`src/phone/core/transport.ts`, `src/phone/boot.tsx`, ...), and exports the same names with the same types. `src/phone/modules.test.ts` checks this (the types with `pnpm typecheck`), reads the table above from this file, and fails for a file of `src/phone/` that has the path of a desktop module that the list does not name.
- Vite modes: `phone` (`pnpm build:phone`; the configuration sets the output folder `mobile/dist/`, which git ignores, so the phone build never writes into `dist/` of the desktop) and `phone-browser` (`pnpm dev:phone`). The mode `phone-browser` also takes `src/phone/dev/transport.ts` in place of the transport: a fake core that answers from the invented data of `src/phone/dev/fakeData.ts`. The tests of the UI (`src/state/fakeCore.ts`) take their default values from the same file.
- The phone transport calls `invoke("remote_call", { command, args })`, and listens with Tauri for each event under its desktop name. Issue 3.1 gives each event of the computer to the webview with the same name and the same payload, or changes this file and this text.
- Each build checks its output: a plugin in `vite.config.ts` (`output-check`) reads the module IDs of each chunk (also of the worker) and fails the build on a module of `forbiddenModulesIn` (`src/phone/modules.ts`). The desktop build refuses each module of `src/phone/`. A phone build refuses each desktop module of its list, because the build did not exchange it. The phone build also refuses `src/phone/dev/`, the fake core and its invented data. The check ignores the case of letters. `pnpm build`, `pnpm bundle` and `pnpm build:phone` run it. `src/phone/viteConfig.test.ts` fails when a mode loses the check.
- A rule of a `*.phone.css` file starts with `[data-form="phone"]` (section 14.1). `src/phone/phoneCss.test.ts` reads each such file and also refuses each at-rule other than `@media`, `@supports`, `@container` and `@layer`.

## 5. The surface: a decision for each command and each event

### 5.1 The contract

```rust
// src-tauri/remote/src/surface.rs
pub enum Access { Phone, DesktopOnly(&'static str) }   // the text says why, for the log and the test
pub enum Effect { Read, Change }   // a read changes no state that a screen shows, and a second run does no harm
pub enum Confirm { Never, Always, When(fn(&serde_json::Value) -> bool) } // true also for arguments it cannot read
impl Confirm { pub fn needed(&self, args: &serde_json::Value) -> bool }

pub struct CommandRule {
    pub name: &'static str,
    pub access: Access,
    pub effect: Effect,
    /// For a change: the events that tell the other screens. Empty only with `why_silent`.
    pub tells: &'static [&'static str],
    pub why_silent: Option<&'static str>,
    pub confirm: Confirm,
}
pub enum EventRule { Forward, ForwardForOpenRoom, DesktopOnly(&'static str) }

pub const COMMANDS: &[CommandRule] = &[/* one entry for each command, in alphabetical order */];
pub const EVENTS: &[(&str, EventRule)] = &[/* one entry for each event, in alphabetical order */];
pub fn command(name: &str) -> Option<&'static CommandRule>;
pub fn event(name: &str) -> Option<EventRule>;
// The defaults in one place (issue 0.1): a name with no entry is refused,
// needs a proof, and is not forwarded. The bridge (2.1) and the phone (3.1)
// use these, never their own default.
pub fn phone_may_call(name: &str) -> bool;
pub fn needs_proof(name: &str, args: &serde_json::Value) -> bool;
pub fn phone_may_get(name: &str) -> bool;

/// The one macro list of the phone commands (issue 0.1): calls `$callback!` with
/// the name of each `Phone` command as an identifier. The bridge makes its arms
/// from it (test 4).
#[macro_export] macro_rules! with_phone_commands { ($callback:ident) => { /* … */ } }
pub const PHONE_COMMANDS: &[&str] = with_phone_commands!(names);

// One pub fn for each `Confirm::When`, so that the phone Rust and the bridge use
// the same one: add_member_is_risky, answer_approval_is_risky, create_room_is_risky,
// edit_member_is_risky, set_agent_defaults_is_risky, set_api_key_fallback_is_risky,
// set_provider_settings_is_risky, set_repo_trust_is_risky, set_room_full_auto_is_risky.
```

The tests that force a decision (`src-tauri/tests/remote_surface.rs`):

1. The names in `COMMANDS` equal `commands::COMMAND_NAMES`, in both directions. A new command fails the test until its author writes a rule. The text of the failure names `src-tauri/remote/src/surface.rs`.
2. The names in `EVENTS` equal the constants of `events.rs` (each `pub const NAME: &str = "…"`, as the frontend test reads them), in both directions.
3. Each `Change` names an event of `EVENTS`, or says why no other screen needs it (not both). A `Read` has neither.
4. The bridge has an arm for each `Phone` command, and for no `DesktopOnly` command. The arms come from one macro list, `with_phone_commands!`, so a missing body does not compile. Until the bridge exists (issue 2.1), the test checks that the list equals the `Phone` entries, and that each phone command has a `pub fn <name>_with` in `src/commands/`. Its list `BODY_COMES_LATER` names the one exception, `app_info`; issue 0.2 adds `app_info_with` and removes it, and the test fails while a listed command has its body.
5. A fixed list in the test names each command that a phone must never get. It must equal the set of `DesktopOnly` commands exactly, so a new desktop-only command (for example each command of the updater, #485) also changes the list. A change of the list is thus a change on purpose, in a review.

Issue 0.1 adds two more tests to the file: the snapshot of section 7.5, and a test that calls each `Confirm::When` function with the JSON of the real Rust types (`NewMember`, `NewRoom`, `AgentSettings`, `AgentDefaults`, `ApprovalAnswer`, `ProviderSettings`), so that a renamed field fails a test and does not make each call risky in silence.

Issue #587 adds test 8: the test reads the arguments of each command from the signature of its `#[tauri::command]` function, for the lines `command.<name>.args` of the snapshot (section 7.5). It fails at a signature that it does not read, and when it does not find each command of `command_list.rs` exactly one time.

### 5.2 The commands of today (73)

The design was written at commit `68c3055` with 61 commands. Issue 0.1 found 73 on `develop`: `send_open_part` (#493), the 10 commands of the updater (#485, issue U1) and `set_room_full_auto` (#500, PR #516). `src-tauri/remote/src/surface.rs` holds the rules; this section explains them.

"Data" in the column "Tells" is the new event of section 11.1. The column lists each event that the command can send for a change, also one that it sends only in some cases or after the answer. Issue 0.1 checked it against the code; the corrections are in the notes below the table.

**Reads (28), all allowed:** `app_info`, `describe_session`, `get_agent`, `get_agent_defaults`, `get_data_info`, `get_member_settings`, `get_notification_settings`, `get_provider_settings`, `get_repo_trust`, `get_room`, `get_room_defaults`, `get_template`, `inspect_repo`, `list_approval_rules`, `list_approvals`, `list_models`, `list_providers`, `list_rooms`, `list_sessions`, `list_templates`, `read_messages`, `read_room_events`, `read_transcript`, `read_turn`, `read_turn_row`, `room_template`, `send_open_part`, `worktree_status`.

`send_open_part` (#493) asks the actor of a member to send its open text as one `member://activity`. It changes no state, so it is a read.

**Changes (30), all allowed:**

| Command | Tells | Asks again on the phone (section 16) |
| --- | --- | --- |
| `add_member` | `member://changed`, `room://changed`, `room://event`; `message://appended` for a summary catch-up | When the preset is Full auto |
| `answer_approval` | `approval://changed`, `member://changed`, `room://changed` (when the last request is answered); for "Always allow" also Data (`approval_rules`) | When the answer is "Always allow", with each choice of #499 |
| `answer_close` | `room://changed`, `room://event` | No |
| `compact_member` | `member://changed`, `room://event` (at the end of the step) | No |
| `continue_message` | `message://appended`, `member://changed`, `room://event`, `room://changed` (in some cases) | No |
| `create_room` | `room://changed` | When an agent has Full auto, or the switch of #500 is on |
| `decide_message` | `message://appended`, `member://changed`, `room://changed` | No |
| `delete_room` | `room://deleted` | Always |
| `delete_template` | Data (`templates`) | No (the dialog of today) |
| `delete_worktree` | Data (`worktrees`) | Always |
| `edit_member` | `member://changed`, `room://event`, `room://changed` (when the role changed) | When the preset is Full auto. It carries the preset that the form loaded (section 11.2) |
| `mark_room_read` | `room://changed` | No |
| `post_message` | `message://appended`, `member://changed` | No |
| `remove_member` | `member://changed`, `room://changed`, `room://event`, `message://appended` | No (the dialog of today) |
| `restart_member` | `member://changed`, `room://event` (at the end of the step) | No |
| `retry_member` | `member://changed` | No |
| `revoke_approval_rule` | Data (`approval_rules`) | No: it takes a right away |
| `save_template` | Data (`templates`) | No: `create_room` asks |
| `set_agent_defaults` | Data (`agent_defaults`) | When the preset is Full auto. It carries the preset that the form loaded (section 11.2) |
| `set_api_key_fallback` | `providers://changed`, Data (`providers`) | When it turns the key on |
| `set_moderator` | `member://changed`, `room://changed`, `room://event`, `message://appended` | No: a moderator is always on Ask |
| `set_notification_settings` | Data (`notifications`) | No |
| `set_provider_settings` | `providers://changed`, Data (`providers`) | When a key is on in the new settings: the phone does not know the stored settings, so each save with a key on asks |
| `set_repo_trust` | Data (`repo_trust`) | When it sets "trusted" |
| `set_room_defaults` | Data (`room_defaults`) | No |
| `set_room_full_auto` | `room://changed`, `room://event`, `member://changed` (each agent, when its new preset applies) | When it turns the switch on. It carries the value that the form loaded (`expected`, section 11.2; #500, `docs/design-m3.md`, section 19.3) |
| `set_room_state` | `room://changed`, `room://event`; `member://changed` at a reopen | No |
| `start_fresh` | `member://changed`, `room://event` | No (the dialog of today) |
| `stop_turn` | `member://changed` (when the turn ends, after the answer), `approval://changed` (each open request) | No |
| `update_room` | `room://changed`, `room://event` | No. The switch of #500 has its own command, `set_room_full_auto` |

The corrections of issue 0.1 against the code: `add_member`, `answer_close`, `compact_member`, `continue_message`, `edit_member`, `remove_member`, `restart_member`, `set_moderator`, `set_room_state`, `start_fresh` and `update_room` also send `room://event`. `answer_approval`, `continue_message`, `decide_message` and `post_message` also send `member://changed`. `remove_member`, `set_moderator` and `add_member` (summary catch-up) also send `message://appended`. `stop_turn` sends no `member://changed` before its answer: the event comes when the stopped turn ends. An edit, a patch or a read mark that changes nothing sends no event. `retry_member` sends its event after the answer.

Issue 0.2 added `data://changed` (section 11.1). It replaced the `why_silent` text `DATA_EVENT_IN_0_2` of each Data command with the event, and added the event to `answer_approval` (only "Always allow" writes a rule), `set_api_key_fallback` and `set_provider_settings`. The constant `DATA_EVENT_IN_0_2` is gone.

**Only at the computer (15):**

| Command | Why |
| --- | --- |
| `choose_cli_path`, `clear_cli_path` | The first opens a file panel on the computer. The second goes with it: a phone could remove a path and not set it again |
| `export_room` | It opens a save panel on the computer. An export on the phone is out of the first version |
| `reveal_data_dir` | It opens a folder on the computer |
| `send_test_notification` | It shows a notification on the computer. The phone has its own test |
| `cancel_update`, `check_for_update`, `confirm_update`, `delete_database_copies`, `dismiss_update_result`, `get_update_status`, `open_release_page`, `set_update_settings`, `skip_update`, `start_update` | The updater acts only at the computer (`docs/design-updater.md`, section 4.2, and section 5.4 here). Each change tells `update://changed`, which is desktop only; `delete_database_copies` has no event, because only the settings group "Data" of the computer shows the copies and reads them again after the call |

`export_room`, `reveal_data_dir`, `send_test_notification`, `get_update_status` and `open_release_page` are reads in the table: they change no state of the app that a screen shows.

### 5.3 The events of today (10) and the new ones

| Event | Rule |
| --- | --- |
| `approval://changed`, `member://changed`, `message://appended`, `providers://changed`, `room://changed`, `room://deleted`, `room://event` | Forward |
| `member://activity` | Forward only for the room that the phone shows (section 6.3) |
| `core://resync` | Forward. The bridge also makes its own for a phone (section 6.3) |
| `core://ready` | Not sent: a phone gets its Welcome only after the core is ready |
| `data://changed` (new, section 11.1) | Forward |
| `remote://changed` (new) | Only at the computer: it holds the live pairing code |
| `update://changed` (#485) | Only at the computer. It does not pass `FanoutSink` (section 6.2). Before a restart for an update, the bridge closes each phone connection with the reason "update" (section 7.3) |

### 5.4 New commands

| Command | Rule |
| --- | --- |
| `get_remote_access`, `set_remote_access`, `begin_pairing`, `cancel_pairing`, `revoke_phone` | Only at the computer. A phone cannot let in another phone, turn remote access on or change its settings. It can only take rights away, with control frames and the proof of section 16: remove itself (`Unpair`), remove another phone (`RemovePhone`), turn remote access off (`TurnOff`) (section 8.4) |
| `list_folders` | Allowed, a read (section 15) |
| The commands of the in-app update (#485) | Only at the computer: a check, an install and a restart. After an update, the OS can ask a question at the computer (section 9.5), and nobody is there to answer. U1 merged first; issue 0.1 wrote the entries of its 10 commands (section 5.2) |
| The wide rule of #499 | No new command is expected: the choice is a part of the answer in `answer_approval` (section 16.2) |
| The switch of #500 | Allowed. The phone asks again when it turns the switch on, not when it turns it off (section 16.3). The command is `set_room_full_auto` (#500, `docs/design-m3.md`, section 19.3) |

Issue 0.2 added these six commands as stubs that answer `internal` ("not implemented"); issue 1.1 builds the five commands of remote access, and issue 3.3 `list_folders`. The signatures (`src-tauri/src/commands/{remote,folders}.rs`):

```rust
// Desktop only. They do not wait for the core: they take the handle of remote access.
async fn get_remote_access(remote: State<'_, RemoteAccess>) -> Result<RemoteAccessView, CommandError>;
async fn set_remote_access(remote: State<'_, RemoteAccess>, change: RemoteAccessChange)
    -> Result<RemoteAccessView, CommandError>;
async fn begin_pairing(remote: State<'_, RemoteAccess>) -> Result<RemoteAccessView, CommandError>;
async fn cancel_pairing(remote: State<'_, RemoteAccess>) -> Result<RemoteAccessView, CommandError>;
async fn revoke_phone(remote: State<'_, RemoteAccess>, key: String)   // PairedPhone::key
    -> Result<RemoteAccessView, CommandError>;
// A phone command: it waits for the core, and its body is `list_folders_with(&Core, FolderQuery)`.
async fn list_folders(query: FolderQuery) -> Result<FolderPage, CommandError>;
```

Each change of the five answers with the new state and tells `remote://changed`. The argument of `set_remote_access` is one change for each call (section 9.1).

**The handle of remote access** (`src-tauri/src/remote/mod.rs`, issue 0.2). The page must show a state also when the core did not start, so the service cannot live only in `Core`:

```rust
#[derive(Clone, Default)]
pub struct RemoteAccess(/* Arc<Mutex<{ service: Option<Arc<RemoteService>>, closed: bool }>> */);
impl RemoteAccess {
    pub fn attach(&self, service: Arc<RemoteService>) -> Result<(), Arc<RemoteService>>; // Err: closed
    pub fn service(&self) -> Option<Arc<RemoteService>>;
    pub async fn stop(&self) -> bool; // takes the service, closes the place, STOP_LIMIT
}
```

- `lib.rs` manages one `RemoteAccess` from the start of the app, as `UpdateHold` of the updater (`docs/design-updater.md`, section 7.1). Each clone sees the same place.
- `state::start` reads `remote::settings`, gives a clone to the core (`CoreConfig::with_remote_access`), and after the core is ready starts `RemoteService::start(&core, settings, hold)` and puts it in with `attach`. `hold` is the `UpdateHold` of the app (issue 2.1: the bridge reads it before the six held commands). When `attach` gives the service back, the core stops already, and the caller stops the service. Else `state::start` sets the hook of the phone notices (section 17).
- `Core::shutdown` and `Core::abort` call `RemoteAccess::stop` first. After that, the place is closed.
- The five commands take `State<'_, RemoteAccess>`. Issue 1.1 owns `remote/mod.rs` and `commands/remote.rs`: it adds to the handle the state that the page shows before the core is ready, and needs no change of `lib.rs` or `state.rs`.
- After a failed start of the core (for example the read of `app_info` in `state::start`), the shutdown of that core closes the handle with no service, and the app does not start the core again in the same process. So a closed handle does not always mean "the app stops": issue 1.1 shows the state "remote access is not available, the core did not start" for a closed handle while the app still runs, and never "the app is stopping".
- `revoke_phone` takes the short key of 8 hex characters. Two phones can have the same short key: issue 1.1 refuses a key that matches more than one phone (`invalid`), and the page then shows the full key. **Changed by issue #599:** the pairing refuses a new phone whose short key a paired phone with another key has (`BadDeviceKey`, in the pairing session before the question and again at the write under the lock of the changes). So the case cannot exist in a list that this version wrote, and the page can name each phone by its short key. The same phone (the same full key) still pairs again (section 8.3). A list of an earlier build can still hold two such phones: the refusal of `invalid` stays for it.

What issue 1.1 built for the handle:

- **The OS side.** The handle also holds the OS side (`notices::RemoteOs`: the panels of section 8.2 and the notifications of section 9.7). `src/remote/` cannot reach an `AppHandle` through `Core` (rule 7), so `lib.rs` calls `remote::install_os(app.handle())` in its setup, before the core starts: one line, outside the files of issue 1.1. `attach` gives the OS side to the service. With no OS side, each question answers "Do not allow".
- **A state with no service.** Before the core is ready, `get_remote_access` gives `off` (no endpoint exists yet) and each change gives `unavailable`. After a failed start of the core (a closed handle with no service) it gives `failed { endpointFailed }`: `Reason` has no kind "the core did not start", and a new kind is a change of `view.rs` and of the snapshot, which issue 1.1 does not own. The page must never read this state as "the app stops". `revoke_phone` also takes the full key of 64 hex characters.

No command answers a pairing question (section 8.2).

## 6. The bridge

### 6.1 A call

A call of a phone runs these steps, in this order:

1. The connection is of a paired phone, and that phone is still in the list.
2. The surface permits the command. Else: `invalid`, "This action works only at the computer."
3. `Confirm` is satisfied: the core computes the rule from the arguments itself, and a risky call must carry a confirmation that names this request ID, this command and the hash of these arguments (section 16.1). Arguments that the rule cannot read count as risky.
4. For a change: the ledger (section 6.4). A change with no `request_id` is `invalid`.
5. `CoreState::ready`, then the body of the command. The bridge reads each argument of the `Call` by the rule of Tauri, so that the `command.<name>.args` lines of the snapshot (section 7.5) describe the wire of the phone: the key is the camelCase name of the parameter of the `#[tauri::command]` function, only an `Option<T>` may be missing, and a missing required key is `invalid`. A serde struct with `rename_all = "camelCase"` gives this rule. The answer or the `CommandError` goes back unchanged. Issue 2.1, owner decision of 30 December 2026: the bridge is stricter than Tauri for the top-level keys of the arguments. An unknown top-level key is `invalid` (serde `deny_unknown_fields`), where Tauri ignores it. The reason: a phone and a computer connect only with the same major and minor version (section 7.5, "The UI types"), so the argument lists of both sides always match, and an unknown key is a fault of the phone. The rule applies only to the top-level keys. A nested type (for example `MessageDraft`) keeps its own serde rules.

A read ends when the connection ends. At most 32 calls of one phone run at the same time. The computer enforces it: the connection permits at most 33 bidirectional streams from the phone (the control stream and 32 calls). More calls wait in the phone.

**The bytes of the calls (issue 2.1).** The calls of one phone hold at most `CALL_BYTES_BUDGET` bytes of `Call` frames at the same time: two frames of the largest size (2 × `CALL_FRAME_MAX`, about 8 MiB). One budget serves each connection of the phone and each change of the phone that still runs, also after its connection ended (round 2 review of PR #600). So the real bound for one phone is about 8 MiB of call frames, and the parsed arguments of those frames. The bridge reads the length of a frame, then waits for its bytes from the budget, at most `CALL_BUDGET_WAIT` (30 s), before it reads the body. A call that does not get its bytes in that time gets `unavailable` with the text "The computer did not read this request: the phone sent too much data at the same time. If the phone sent this action before, it can be done already. Look before you try again." The bridge did not read the call, so it does not know if the call is a resend of a change that ran: the text is true in both cases. **Changed by issue #599** (review of PR #600, P3 2): the budget serves its calls in order, so a small Stop or Deny could wait up to 30 s behind a large call of the same phone. A small call (a frame of at most `SMALL_CALL_MAX`, 16 KiB, with its length) takes its bytes from the budget when they are free at once, else from a reserve of its own, `CALL_RESERVE_BYTES` (64 KiB for each phone). So the bound for one phone is `CALL_BYTES_BUDGET + CALL_RESERVE_BYTES`. A small call that does not fit in the reserve either waits, at most `CALL_BUDGET_WAIT`, and takes the first bytes that come, of the budget or of the reserve (review of PR #622). `tests/remote_loopback.rs` holds the bound of the reserve, the order (the budget first) and both ways out of a wait. The bytes come back when the arguments are gone: at the end of a read, or at the end of the body of a change. With no budget, 32 calls of 4 MiB of one phone could make the computer hold a few GiB (the parsed arguments take more memory than their bytes). The answers have their own limit (section 6.5) and are not in the budget. Issue 4.1: the client checks the 4 MiB limit of the arguments before a call.

### 6.2 One order of events for all screens

`TauriSink` is behind a new `FanoutSink`. `emit` takes one lock, gives the event to the lanes of the window and to the lanes of each phone, and returns. It does no other work under the lock and never waits. So each screen sees the same order. The lock is a plain mutex with no `await` in it.

A phone that is slow, or that does not answer, never delays the window, the hub or another phone.

Two events do not pass `FanoutSink`: `core://ready` (sent before the core exists) and `update://changed` of the updater (sent with `AppHandle::emit`, because it must work while the core stops). Both are desktop only (section 5.3). A new event that does not use `EventSink` needs a `DesktopOnly` entry: the test of section 5.1 compares the constants of `events.rs`, not the path of the send.

Issue 0.2 built `FanoutSink` in `events.rs`, with one target, the window, for real:

```rust
pub struct FanoutSink { /* Mutex<{ window, others: Vec<(TargetId, Arc<dyn EventSink>)> }> */ }
impl FanoutSink {
    pub fn new(window: Arc<dyn EventSink>) -> Self;
    pub fn add_target(&self, target: Arc<dyn EventSink>) -> TargetId; // under the lock
    pub fn remove_target(&self, id: TargetId) -> bool;                // under the lock
    pub fn target_count(&self) -> usize;                              // other than the window
}
// Core::fanout() -> Option<&Arc<FanoutSink>>; CoreParts::with_fanout(..)

// Issue 2.1: the second kind of target, the lanes of a phone.
pub enum PhoneEvent {
    State { name: &'static str, payload: Box<str> }, // the JSON of the payload
    Activity(ActivityEvent),
    Unwritable { name: &'static str },               // the JSON failed: a resync
}
pub trait PhoneTarget: Send + Sync { fn push(&self, event: &Arc<PhoneEvent>); }
impl FanoutSink {
    pub fn add_phone(&self, target: Arc<dyn PhoneTarget>) -> TargetId; // under the lock
}
pub fn payload_json(event: &UiEvent) -> serde_json::Result<String>;
```

Issue 2.1: `emit` makes one `Arc<PhoneEvent>` before the lock, only when a phone is connected and `phone_may_get(name)`, and gives the same pointer to each phone. So a large event is serialized one time and is never copied for each phone under the lock. `remove_target` removes a target of either kind.

`Core::start_parts` puts the sink of the window behind it, and the notifier wraps it: `Notifier(FanoutSink(TauriSink))`. Under the lock, `emit` gives the event to the window, then to each other target. A target other than the window gets only an event with `phone_may_get(name)` (section 5.1): so `remote://changed`, which passes `EventSink`, reaches only the window. With no other target, the window gets the event with no copy. Issue 2.1 adds the lanes of each phone as a target.

The rules of a target, because its `emit` runs under the lock: it never waits, it never calls back into the same `FanoutSink` (the lock is not reentrant), and it never panics (a panic goes into the caller of `emit`, for example the hub task). `emit` clones the event for each target under the lock; for a large message body, issue 2.1 gives the lanes of a phone a shared pointer, or serializes outside the lock.

The mark of dropped activities (`ActivityEvent::lost`, #554) is not a part of the event that `emit` gets: each lane sets it when it drops an activity event. So `FanoutSink` passes each activity event as it is, and the activity lane of each phone sets its own mark (section 6.3).

### 6.3 The lanes of a phone

Each phone has the two lanes of `Lanes` in `events.rs` (state: 1024 entries; activity: 256 entries), with the same rules: a full state lane becomes one `core://resync`, a full activity lane drops the oldest entry. The lanes of one phone also have a limit of 8 MiB together. When the bytes pass it, the lanes are emptied and the phone gets one `core://resync`. So 8 phones hold at most 64 MiB, and a phone that never sends an `Ack` cannot hold more. Changes for a slow link:

- **Credit.** At most 256 KiB of events are on the way. The phone sends `Ack { seq }` after it gave an event to its UI. With no credit left, events wait in the lanes. An event that is larger than 256 KiB goes out alone.
- **Join.** Two live texts of the same turn that are next to each other in the activity lane become one before the send. A mark of dropped activities (`lost`, #515; `docs/design-agent-view.md`, section 4.2) is never joined with a text, and an empty of the lanes at the byte limit never drops a mark without the `core://resync` that follows it.
- **Interest.** The phone says which room it shows and if it is in front. It gets `member://activity` only for that room, and none in the background or while it is locked.
- **Seq and Ack (issue 2.1).** One counter of the boot gives the `seq` of each frame of each connection, so a `seq` is never used two times in one boot. An `Ack` is taken only when its `seq` is a frame of this connection that the phone did not acknowledge; it acknowledges that frame and each earlier one. Each other `Ack` (an old connection, a repeat, a `seq` that was never sent) is ignored.
- **Notices of the computer (issue 2.1).** The frame `Notice` goes in the state lane. Besides the kinds of section 17 (`approval`, `agent_error`, `guardrail`, `quiet`, `api_key_route`), the bridge sends `new_phone` (section 9.7: `roomName` is the name of the computer, `memberName` the name of the new phone, to each other connected phone), and four kinds for a removal or an unpair that this phone asked for, to that phone only: `removed` (the other phone is out of the list; `memberName` is its name), `not_saved` (the change is in effect in memory, but the key store did not take the new counter: an older copy of the settings could undo it), `not_removed` (nothing changed: for example `remote.json` was not written, or the short key names no phone or more than one phone), and `removal_pending` (the removal did not end in the limit of 5 s, for example while the computer shows a panel; it goes on in its own task). The `roomName` of each is the name of the computer. The switches of the computer do not apply to them.
- **The answer to a removal from a phone (round 2 review of PR #600).** Each answer is true when the phone gets it. A removal of another phone ends in time with `removed`, `not_saved` or `not_removed`. After the limit, the phone gets `removal_pending` at once and one of the three when the removal ends, while it is connected. An unpair ends in time with `Unpaired` and the close `NotPaired` (after `not_saved` when it is not saved), or with `not_removed`: then the phone stays paired and connected, and gets no `Unpaired`. After the limit, the phone gets `removal_pending` and no close: the client must not read the outcome as "unpaired" while the removal can still fail. When the removal ends in effect, the computer closes the connection with `NotPaired`; when it fails, the phone gets `not_removed`. The unpair takes the connection out of the list of connections while the removal runs, so that the removal does not close it before the answer; when it puts the connection back and another connection of the same phone came in the meantime, this connection closes with `Replaced`. **Changed by issue #599** (review of PR #600, P3 3): the watch of the removal starts in that case too, and its result goes to the other connection as a notice (`removed`, `not_saved` or `not_removed`), so a failed removal never loses its `not_removed`. So no connection stays outside the list, and a revoke at the computer closes each connection of the phone. Issue 4.1: the phone app has a text for `removed`, `not_removed` and `removal_pending`.
- **Start.** The lanes begin at the moment of the connection, before the Welcome. The Rust of the phone gives its UI one `core://resync` after each Welcome and after each unlock. The UI reads again as today, and `EventGate` applies the held events after the read result. This works also when an answer and an event arrive in another order, because they use different streams.

### 6.4 A change runs one time

- The phone makes a random `requestId` for each change.
- The computer keeps a ledger for each phone in memory: request ID, a hash of the command and the arguments, and `Running` or the answer. An entry stays for 10 minutes after its end, at most 64 for each phone. An answer over 16 KiB is kept as "done, read again". So the ledger of one phone holds at most about 1 MiB, and of 8 phones about 8 MiB. Issue 2.1: a request for a kept "done, read again" gets `unavailable` and the text "The action was done, but its answer is too large to keep. Read the state again." Only the request ID of a confirmed call also goes into the list of the boot that the control frames use (section 7.2).
- **The rule of a full ledger (issue 2.1, round 1 review of PR #600).** A change that the phone can still send again never runs a second time. The phone sends an open change again only within `OPEN_CHANGE_LIFE` (5 minutes, `remote/src/client.rs`) from its first send, also when connections come and break in that time (round 2 review of PR #600). **Changed by issue #599** (review of PR #600, P3 1): the life ends at the earlier of 5 minutes on the wall clock and 5 minutes on the monotonic clock (`Clock::monotonic_ms`), so a wall clock of the phone that goes back while the link is down does not make it longer. A `CallRequest` is not `Clone`, and `Link::call` takes it: so its request ID goes out with one call only, and a copy cannot give that ID a new life. The computer keeps an ended entry for the same time from the end of the change, and the end comes after the first send: so each resend arrives while its entry is still there, and an entry that ended less than 5 minutes before never goes. The bridge takes the value from the same constant (`bridge::RESEND_WINDOW`). When the ledger has 64 entries, a new change pushes out the entry that ended first among the entries that ended at least 5 minutes before (the end order, not the start order). When no entry is that old (each one runs, or ended in the last 5 minutes), the computer refuses the new change with `unavailable` and the text "This phone sent too many actions in the last 5 minutes. The action was not done. Wait a few minutes, then try again." The refused change did not run, and it takes no entry. The byte limit needs no other rule: 64 entries of at most 16 KiB each fit in it.
- **The worst case.** A phone that sends 64 changes in 5 minutes (each one in its turn, for example 64 `mark_room_read`) gets this refusal for each further change until its oldest entry is 5 minutes old; then one change for each entry that passes its window. The reads do not use the ledger: they still work, and a resend of a kept change still gets its answer. A normal phone sends far fewer changes: `mark_room_read` goes at most once for each room that the phone opens.
- A change runs in its own task. A lost connection does not stop it, and a revoke does not stop it either.
- After a new connection with the same `bootId`, the phone sends each open change again with its old ID. The computer gives the kept answer, or waits for the running task. The same ID with other content is `invalid`.
- A new `bootId` means that the app restarted: the ledger is gone. The phone then never sends the change again. It says "It is not known if this action was done. Look before you try again." and the composer keeps the text. The same rule applies 5 minutes after the first send of the change.
- With no connection, a new action fails at once with the kind `unavailable`. The phone keeps no list of actions for later.

### 6.5 Limits of size

| Item | Limit |
| --- | --- |
| Control frame, pairing frame | 64 KiB, 4 KiB |
| Arguments of a call | 4 MiB |
| Answer of a call | 8 MiB. A larger one gives `invalid` with the text "The answer is too large for the phone." |
| One event | 1 MiB. A larger one becomes a `core://resync` |

**The transcript.** Today a page has up to 50 turns, with up to 16 KiB for each tool result, and the view reads each whole result (up to 256 KiB) by itself near the visible area. This is too much for mobile data. `read_transcript` and `read_turn` get one optional argument, `resultPreviewBytes` (at most 16 KiB, which stays the default). Issue 0.2 built it: no value or a larger value gives 16 KiB; the bodies `read_transcript_with` and `read_turn_with` take it as their last argument, `Option<u32>`. On the phone:

- One page has 5 turns, with a preview of 2 KiB for each tool result. When the answer is too large, the phone asks for fewer turns, down to 1.
- The text and the thinking summary of an agent stay whole.
- A longer tool result shows its size and the button "Show all (180 KB)". The whole result loads only at a tap (`read_turn_row`). The desktop view does not change: the owner wants no click there (#490). This difference is a proposal.

There is no compression in the first version. The slow-link test (section 21) measures the bytes of the open of a room, and the result decides about it later.

## 7. The protocol

### 7.1 Connections and streams

| ALPN | Use |
| --- | --- |
| `aichatrooms/pair/1` | One pairing (section 8) |
| `aichatrooms/remote/1` | A paired phone |

On `aichatrooms/remote/1`:

- **Control**: the first bidirectional stream, opened by the phone. It has the highest priority.
- **Events**: one stream from the computer to the phone, opened after the Welcome. Its priority is higher than that of the calls.
- **Calls**: the phone opens one bidirectional stream for each call. It writes one frame and gets one frame.

One frame is a length (4 bytes, big endian) and JSON. The reader checks the length before it reserves memory. No early data (0-RTT) is used, so nobody can play a recorded call again.

### 7.2 The frames

```rust
// src-tauri/remote/src/wire.rs. Each enum has serde(tag = "type", rename_all = "camelCase").
pub enum FromPhone {
    Hello { protocol: u32, app_version: String }, // the name of the phone comes from the pairing only
    Interest { room: Option<String>, front: bool },
    Ack { seq: u64 },
    Unpair,
    RemovePhone { phone: String, confirmation: Confirmation }, // the short key of another phone
    TurnOff { confirmation: Confirmation },
}
pub struct Confirmation {         // made by the phone Rust after the proof (section 16.1)
    pub request_id: String,
    pub command: String,
    pub args_hash: String,        // SHA-256 of the canonical JSON of the arguments
}
pub enum FromComputer {
    Welcome { protocol: u32, app_version: String, computer_name: String, boot_id: String },
    Unpaired,
}
pub struct Call {
    pub command: String,
    pub args: serde_json::Value,
    pub request_id: Option<String>, // each change has one
    pub confirmation: Option<Confirmation>,
}
pub enum Reply { Done { value: serde_json::Value }, Failed { kind: String, message: String } }
pub enum Push {
    Event { seq: u64, name: String, payload: serde_json::Value },
    Notice { seq: u64, kind: String, room_id: Option<String>, room_name: String, member_name: Option<String>, count: u32 },
}
```

**Changed by issue #599.** `Notice` has `room_id` (`#[serde(default)]`, so a frame of an earlier computer still reads). It is the ID of the room of the notice, and `None` for a notice of the computer itself (a new phone, a removal), whose `room_name` is the name of the computer. The phone decides "this room is open in front" (section 17) by the ID; only a frame with no ID falls back to the name.

A reader ignores a field that it does not know: no frame type has `#[serde(deny_unknown_fields)]`, and a crate test decodes each sample with one more field in each JSON object. A frame `type` that it does not know closes the connection with `BadFrame`. `Debug` of `Call`, `Reply` and `Push` shows the name and the size, never the content.

What issue 0.1 added to the contract of `wire.rs`:

- The fields of each frame are camelCase on the wire (`appVersion`, `bootId`, `requestId`, `argsHash`), with `rename_all_fields = "camelCase"` on each enum. `Call.request_id` and `Call.confirmation` are left out when they are `None`.
- `args_hash` is the lowercase hex of SHA-256 of `canonical_json(args)`: the keys of each object in the order of their bytes, no white space, strings and numbers as `serde_json` writes them. It does not depend on the order of the keys in a map, so both sides get the same text. `Confirmation::for_call` makes one and `Confirmation::matches` checks one.
- A request ID: `new_request_id()` gives 32 lowercase hex characters from the random source of the OS. The computer accepts 1 to 64 characters of `A-Z`, `a-z`, `0-9`, `-` and `_` (`is_request_id`).
- The framing: `encode` and `write_frame` refuse a frame over the limit of the stream, so a writer never sends what the reader refuses. `read_frame` reads from each `tokio::io::AsyncRead` (the streams of `iroh` are one): it checks the length first, and the buffer grows only with the bytes that arrive (at most 64 KiB more than arrived). `decode` reads one whole frame from bytes. `FrameError` is `Ended` (the stream ended before a frame), `Cut`, `TooLarge`, `BadJson { fault, line, column }` or `Io`; it never holds content, and `close_code()` gives `BadFrame` for `Cut`, `TooLarge` and `BadJson`.
- The limits of a whole frame: the limit of section 6.5 for the arguments, the answer or the payload, plus 64 KiB for the rest of the frame (`ENVELOPE_MAX`): `CALL_FRAME_MAX`, `REPLY_FRAME_MAX`, `PUSH_FRAME_MAX`. `CONTROL_FRAME_MAX` and `PAIR_FRAME_MAX` are the whole frame. `MAX_CALLS` is 32 and `MAX_BIDI_STREAMS` is 33.
- The time limits of section 7.4 are constants of `wire.rs`, so that both sides use the same keep-alive and the same end of a connection with no traffic.
- The texts of the bridge are constants: `DESKTOP_ONLY`, `ANSWER_TOO_LARGE`, `NEEDS_NEWER_COMPUTER`.
- `decode` gives `FrameError::Trailing { extra }` for bytes after a whole frame (a `BadFrame`).
- **The confirmation of a control frame.** `RemovePhone` and `TurnOff` carry a `Confirmation` with the command name `remove_phone` (`REMOVE_PHONE_COMMAND`) with the arguments `{"phone": "<short key>"}`, or `turn_off_remote_access` (`TURN_OFF_COMMAND`) with the arguments `{}`. These names are not commands of `command_list.rs`. The phone makes it with `Confirmation::for_remove_phone(request_id, phone)` or `Confirmation::for_turn_off(request_id)` after the prompt of the OS; the computer checks it with `confirms_remove_phone(phone)` or `confirms_turn_off()`. A control frame has no call around it, so its `request_id` is a new random ID (`new_request_id()`). The computer refuses an ID that it saw before in this boot, also the ID of a call.

### 7.3 Close codes

| Code | Name | What the phone does |
| --- | --- | --- |
| 1 | `NotPaired` | Stops. "This computer removed this phone. Pair it again." |
| 2 | `Version` | Stops. Section 7.5 |
| 3 | `RemoteOff` | Stops. "Remote access is off on the computer." |
| 4 | `Replaced` | Stops. A newer connection of the same phone is open |
| 5 | `Stopping` | Tries again. "The app on the computer closed." With the reason "update": "The app on the computer restarts for an update." (section 9.5) |
| 6 | `BadFrame` | Stops, with a line in the log |

"Stops" means that the phone tries again only when the user asks, or when the app comes to the front.

A code that the phone does not know (`CloseCode::from_code` gives `None`) is a normal close: the phone shows the general text of a closed connection and tries again by its usual rule (`RETRY_FIRST` to `RETRY_MAX`). So a new close code keeps the protocol number, if this is acceptable for an old phone (decided in the review of PR #556). Never renumber a code and never use a number again. Only the number is on the wire: the snapshot has one line `wire.close.code.<number>` for each code (section 7.5).

The reason bytes of a close: for `Version`, a `ComputerVersion { oldestProtocol, protocol, appVersion }` as JSON, so that the phone names the side to update (`ComputerVersion::side_for`); for `Stopping` before a restart for an update, the bytes `update` (`STOPPING_FOR_UPDATE`); else empty. `CloseCode::tries_again()` is true only for `Stopping`.

### 7.4 Time limits

| Step | Limit |
| --- | --- |
| Dial with the known relay, then with the lookup | 5 s, then 20 s |
| Hello to Welcome | 10 s |
| A read with no answer | 60 s, then "try again". `list_models` and `list_sessions` keep their own limits |
| A change with no answer while the connection is alive | No limit: the phone shows that it waits |
| Connection with no traffic | A keep-alive each 5 s, the end after 20 s |
| Time between two tries | 1 s, doubled up to 30 s. A change of the network, or the app in front, tries at once |

**What issue 1.2 added (the client, `remote/src/client.rs`).** Issues 2.1 and 3.1 build on these points:

- The event stream is a unidirectional stream that the computer opens after the `Welcome` (`Connection::accept_uni` on the phone). The phone sends `Ack` and `Interest` on the control stream. The phone says its last `Interest` again after each `Welcome`.
- A call is one bidirectional stream: the phone writes one `Call` frame and finishes its side, then reads one `Reply` frame. An open change goes again on a new stream with the same `Call` (the same request ID, command, arguments and confirmation).
- The phone closes the connection with `BadFrame` and stops when a frame of the computer does not read (also a second `Welcome`), on each stream. A pairing connection has no close code: a pairing that ends with no answer is `Reason::Unreachable`.
- A close code that the phone does not know, and a code 0, give the general text of a closed connection, `Reason::Stopping { update: false }` ("The app on the computer closed."), and the phone tries again (section 7.3). A connection that breaks with no close code gives `Reason::Unreachable` (or `Offline` when the OS says so), and the phone tries again. A `Version` close whose reason does not read names the phone as the side to update.
- A poke (the app in front) or a change of the network ends the wait that follows it. A poke during a dial that fails gives a new try at once. A poke while the phone is connected does not undo a later stop or the first wait of 1 s, and no poke before a stop undoes that stop.
- When a call stream ends with no `Reply` and the connection is still alive 1 s later, an open change ends with "It is not known if this action was done" and does not go again. When the connection ends too, it is a break, and the change goes again on the next connection. So the computer never ends a call stream with no `Reply`, also not by a reset or a drop (in `noq` 1.7.0 a dropped send stream is finished, not reset, so the phone sees a stream with no `Reply`). At a quit, the computer closes the connection (`RemoteOff` or `Stopping`) before its call tasks end.
- The first answer of the computer to a pairing `Hello` has the limit of a `Welcome` (10 s); with no answer, the phone says that the computer does not answer.
- Issue 2.1: at a stop of remote access (`RemoteService::stop`: the quit, the shutdown of the core, the stop for an update), the computer closes each connection, then ends the tasks of the bridge (at most 200 ms), then waits for the close of the endpoint in what is left of `STOP_LIMIT` (500 ms in all). So the tasks of the bridge end also when the close of the endpoint uses the whole limit. A "Turn off" (the page, the tray, a phone) closes each connection: each call ends with its connection, and a change that runs goes on to its end (section 6.4).
- The phone permits the computer one unidirectional stream (the events) and no bidirectional stream. `iroh` opens no stream of its own.
- `Reason::WaitsForPassword` (section 9.5) is not made by the client: the phone does not know the system of the computer. Issue 4.1 decides it, or the `Welcome` gets a field for it.
- The client stops to read the event stream while the phone app does not take its events (a queue of 64). The credit of section 6.3 then stops the sends of the computer.

### 7.5 The version

- `PROTOCOL` starts at 1. The computer accepts each version from `OLDEST_PROTOCOL` to `PROTOCOL`. The phone sends its number, and the Welcome says the number in use.
- A change that adds a command, an event, an optional field or an optional argument of a command keeps the number. A phone does not know a new event and ignores it. An old computer answers a command that it does not know with `invalid` and "The computer needs a newer version of the app.".
- A change that removes, renames or changes something raises `PROTOCOL`. The author then says in the PR how long the old one works.
- A test keeps this true: `src-tauri/remote/surface.snapshot.txt` (built in issue 0.1). It has one entry on each line, `<key> <value>`, in the order of the keys, with no count and no hash over everything, so that git merges two PRs that each add something (`AGENTS.md`, "Parallel work"):
  - `protocol` and `oldestProtocol`;
  - `command.<name>`: can a phone call it, read or change, and the proof (`never`, `always`, `when`), with no text of a reason and no event list;
  - `command.<name>.args` (issue #587), only for a command that a phone can call: each argument on the wire as `<key>:<type>`, with `?` after the key of an optional argument, in the order of the keys, or `-` for none. For example `command.read_messages.args afterSeq?:Seq limit?:u32 roomId:RoomId`. The one source is the signature of the `#[tauri::command]` function in `src/commands/<area>.rs`, because Tauri reads each argument by it: the key is the Rust name in camelCase, only an `Option<T>` may be missing, and the arguments that Tauri gives itself (`State`, `AppHandle`, `Window`, `Webview`, `WebviewWindow`) are not on the wire. The type is the Rust text with no spaces and no `Option<..>`. The reader in `tests/remote_surface.rs` is strict: an attribute with arguments (such as `rename_all`), a pattern or `mut` in place of a name, a comment in the signature, an unknown argument that Tauri makes (such as `Request`), a bare name of a type that Tauri gives with no import of that name from `tauri` in a form that it reads (`use tauri::Window;`, or a `use tauri::{..}` group with no nested group, also over more than one line; else write `tauri::Window`), or a type that it does not read fails the test with the file and the line, and the test checks that it found each command of `command_list.rs` exactly one time. The limits: a type alias of an `Option` counts as required, and the bridge (issue 2.1) must read the arguments of a `Call` by the same rule (section 6.1, step 5), else these lines do not describe the wire of the phone. The one difference, which these lines do not show: the bridge refuses an unknown top-level key (owner decision of 30 December 2026, section 6.1, step 5), because both sides have the same minor version and so the same lists;
  - `event.<name>`: the rule of the event;
  - `binding.<file>`: the SHA-256 of each `.ts` file of `src/bindings/` (not `RemoteSurface.json`, which the `command.*` lines already cover, and no other file, such as a `.DS_Store` of the OS). The phone runs its own copy of the whole UI and of each of these files, and no list in the code maps a command to its types, so each file has a line. The cost: a PR that changes a type of a desktop-only command also runs the script;
  - `wire.<key>`: `aichatrooms_remote::sample::protocol_sample()`:
    - `wire.frame.<Kind>.<variant>[.<case>]`: the JSON of a sample of each variant of each frame of `wire.rs` and `pairing.rs`, with a case `max` (the largest value of each number type, so a narrower type does not compile), a case with no value for each optional field, and a case `unknown*` with a value that no list has for each open string field (`Call.command`, `Push::Event.name`, `Push::Notice.kind`, `Reply::Failed.kind`). A field that later gets a closed type does not decode the old sample;
    - `wire.nullable.<Kind>[.<variant>]`: the fields of each variant that a reader of this build accepts as `null`, as JSON paths. The test finds them from the type: it decodes each sample with each field set to `null`. A field that is `-` (no field) or a `serde_json::Value` (such as `payload`) counts as it is;
    - `wire.variants.<Type>`: the names of the variants of each enum of the wire, also of an enum inside a frame (`UpdateSide`) and of `CloseCode`. The list comes from serde itself (`sample::variant_names`), not from a list that a person writes. So a new variant changes this line also when it has no sample, and the test `each_variant_has_a_sample` fails until it has one. serde lists an alias as a name too: the wire allows no `#[serde(alias)]` on a variant;
    - `wire.close.code.<number>`: the name of each close code and `tries_again`;
    - the close reason `update`, the ALPNs, the limits, the time limits, the texts of the bridge, the rule of `canonical_json` and `args_hash`, and the pairing values (the QR text with and without its optional parts, the six digits, the pairing key);
    - the rules that are code, as fixed cases: `wire.when.<command>.<case>` (`proof` or `none`) for each `Confirm::When` function with the arguments `empty`, `safe`, `safeOther`, `risky`, `riskyOther` and `riskyThird` (a crate test requires `proof` for `empty` and each `risky*` case, and `none` for each `safe*` case), `wire.version.*` for `protocol_in_use`, `ComputerVersion::side_for` and `app_version_side`, and `wire.requestId.*` for `is_request_id`. The cases are fixed, so they do not see each change of a rule: test 7 of section 5.1 checks each `When` function against the JSON of the real types.
- When the tree differs from the file, the test fails, lists each difference, marks each breaking one, and names the command to run. `pnpm remote:snapshot -- --compatible` writes the file only when no difference is breaking. Breaking: a removed or changed rule of a command or event that a phone can reach (from read to change an old phone sends no request ID; from `never` to `when` it sends no proof), a changed `wire.variants.*` line (a new variant: an old reader closes with `BadFrame`; a removed or renamed one: an old writer still sends it), but not for `CloseCode`, an old frame sample that the new type does not decode (a new field with no serde default, a changed type, an open string that became a closed list), a field of an old sample that joins its `wire.nullable.*` line (an old reader requires it, and a new writer can send `null` or leave it out), a field that leaves that line (an old writer can send `null`), a removed or changed `wire.close.code.*` line (other than a new name), a frame sample whose old fields are not all in the new sample with the same values (a removed or renamed field), a removed frame sample, a `wire.when.*` case that changes from `none` to `proof` (an old phone sends no proof), a new required argument of a phone command (an old phone does not send it), a removed argument (an old phone still sends it, and the computer ignores it), an optional argument that becomes required, a changed type of an argument, unless the old type has a `binding.<type>.ts` line in the old file and the new type has one in the new tree (so a change of a plain type, of an alias such as `Seq`, of a `Vec<..>`, of a tuple or of `serde_json::Value` breaks: no other line shows it), a new `command.<name>.args` line of a phone command in a file that already has `args` lines (it counts as a change from `-`: somebody removed the old line), and a changed or removed constant or rule case. Not breaking: each addition of a command, an event, a constant, a sample or a close code, a new field of a frame with `#[serde(default)]` (also when it joins its `wire.nullable.*` line), a new name of a close code, a `wire.when.*` case that changes from `proof` to `none`, a new optional argument, a required argument that becomes optional, the first `command.<name>.args` line of a command (a new phone command, a desktop-only command that a phone can now call, or the first snapshot with arguments: a file with no `args` line), a change of a desktop-only rule, a changed binding hash, and a change of an argument from a type with a binding file in the old file to a type with a binding file in the new tree (the author decides; the binding hashes show the change of the type). For a breaking change, raise `PROTOCOL` and run `pnpm remote:snapshot` with no flag; it writes the file only when `PROTOCOL` or `OLDEST_PROTOCOL` changed. `pnpm remote:snapshot` writes `src/bindings/` first. After a merge conflict in the file, keep the lines of `develop` in each conflict and run the script again, so that the test compares the change with `develop`; a file with a merge marker or a key on two lines does not read, and the test says so.
- `app_version_side(phone, computer)` compares the major and minor versions (a pre-release part such as `-beta.1` does not count) and gives the side with the older version. `protocol_in_use(phone)` gives the number in use, or the side to update.
- When the numbers do not fit, the sentence names the side to update: "Update the phone app" or "Update AI Chatrooms on the computer". The button opens the release page, a constant of the app.
- **The UI types.** The phone runs its own copy of the React UI and of the binding types. So the Welcome also compares the app versions: the phone and the computer must have the same major and minor version (for example 0.2.1 and 0.2.4). Else the phone stops with the sentence of the side to update, as above. The release check refuses a patch release whose snapshot differs from the snapshot of the first release of its minor version. So a patch release never changes a type that the phone uses, and the person does not decide it.
- The update notice of the desktop (#485) says "Update the phone app too" when the minor version changes (section 22.1).
- When the computer has a newer patch version than the phone, the settings of the phone show one line: "A newer phone app exists.".

## 8. Pairing

### 8.1 The steps

1. At the computer, the user opens Settings, "Remote access", turns it on, and selects "Pair a phone".
2. The core makes a random secret of 32 bytes. The page shows it as a QR code. It is good for 5 minutes and for one try. Only one code is alive. A close of the page, or "Cancel", ends it. For a phone with no camera, "Show as text" shows the same text. The app never puts it on the clipboard and has no Copy button, because other programs, also agents, can read the clipboard, and some systems send it to other devices. The page says: "This text is like a password for 5 minutes." The secret, the pairing key that comes from it and the public key of the pairing key live only in memory, on the computer and on the phone. They end with the code. The app never writes them to `remote.json`, to the key store or to a log.
3. The phone scans the code, or the user types or pastes the text. The phone refuses a text whose secret does not decode to exactly 32 bytes: a shorter secret never feeds the derivation, because the public pairing key is visible at the relay and a short secret could be found from it offline. The phone derives the pairing key (below), and connects on `aichatrooms/pair/1` with it, on an endpoint only for the pairing. That endpoint has no publisher (section 10) and closes after the session. The phone sends the secret, its name and the public key of its lasting device key, and shows six digits. The phone makes its device key separately and never stores the pairing key. When the computer says that the code was already used, the phone says: "Another device used this code. Choose 'Do not allow' at the computer."
4. The computer accepts a pairing session only when `Connection::remote_id()` is the pairing key of the current pairing window. It compares the secret in constant time. It refuses a device key that equals the pairing key or the key of the computer. The first pairing session uses the code: each try, right or wrong, ends the code for a pairing. **The pairing window** runs from the start of the code until the first of these: the user answers the panel, the user closes the page or selects "Cancel", or the 5 minutes end. The pairing key passes the filter (section 8.5) for the whole pairing window, also after a try used the code. Each later session in the pairing window gets the answer "already used". After the pairing window, the pairing key is ignored like each unknown key.
5. The core shows a panel of the OS: the name that the phone gave and the same six digits. "Allow only when your phone shows the same number. If your phone shows an error or no number, choose Do not allow." The name is quoted text of at most 40 characters. The core removes each control character, each format character (Unicode classes Cc and Cf, also the marks that change the direction of text) and each line or paragraph separator. After the pairing, the app uses only this stored name. The `Hello` frame has no name.
6. "Allow" writes the phone to the list, and the phone writes the computer to its list.

The message "Another device used this code" is best effort. Two devices with the same pairing key have the same key at the relay, and an honest relay sends the packets for a key only to the device that connected last (`iroh-relay` 1.7.0, `src/server/clients.rs`, `register`). So the phone that loses the race can also get no answer, or lose its session. The defense is the text of the panel in step 5: "If your phone shows an error or no number, choose Do not allow."

```
aichatrooms-pair:1?id=<public key of the computer>&s=<secret>&r=<relay URL>&n=<computer name>
six digits = first 8 bytes of SHA-256("aichatrooms-pair-code/1" | id computer | id phone | 16 random bytes of the computer) mod 1000000
pairing key:
  okm  = HKDF-SHA256 (RFC 5869): IKM = the 32 bytes of the secret, decoded from the QR text;
         no salt (RFC 5869: a string of 32 zero bytes); info = the 22 ASCII bytes "aichatrooms-pair-key/1"; L = 32
  key  = iroh::SecretKey::from_bytes(&okm), the 32 bytes as the Ed25519 seed
  test vector (a made-up secret):
    secret     000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f
    okm        1c477c982cb6387710881f721e73f4021490ad253416d429a672127fe38edba5
    public key 5f8ca3678e97347c43e9182e2f80c02e7562f3d67718a27347d4da0f9a3c8776
```

One function in `remote/src/pairing.rs` (issue 0.1) makes the pairing key, with this test vector. The computer (issue 1.1) and the phone (issue 1.2) both use it. The test vector was computed two times: with the crates `hkdf` 0.13, `sha2` 0.11 and `iroh-base` 1.7.0, and with the Python package `cryptography`.

The ID of the phone (`id phone` above) is the public key of the device key that the phone sent in the pairing session. The pairing session proves only the pairing key. The device key is proved by the first connection on `aichatrooms/remote/1` (section 8.3: the entry stays "not confirmed" until then). So the app gives rights to a phone ID only after a connection proved it, never to a value that the phone sent alone. The six digits and the entry "not confirmed" use the device key before that proof; they give it no right.

What issue 0.1 fixed in `pairing.rs`, so that issues 1.1 and 1.2 can run at the same time:

- `id` and `s` are lowercase hex (64 characters each); a reader also takes upper case. `r` and `n` are percent-encoded, and the writer leaves out each one that has no value. `r` must be an `https` URL with a host. A reader ignores white space at the start and at the end, and a field that it does not know. It refuses a field that is there two times. The name `n` goes through the same clean-up as a phone name. `Debug` of `PairingText` does not show the secret.
- The clean-up of a name (`clean_name`) also removes white space at the start and at the end, and it gives `None` when nothing is left. The six digits use the domain `aichatrooms-pair-code/1`; a test value fixes them.
- The frames on `aichatrooms/pair/1` (one each, at most 4 KiB, with `type` and camelCase fields as in section 7.2):

```rust
pub enum PairFromPhone {
    Hello { secret: String, phone_name: String, device_key: String, protocol: u32, app_version: String }, // Debug hides the secret
}
pub enum PairFromComputer {
    Challenge { nonce: String },          // the hex of 16 random bytes, after a right secret
    Paired { computer_name: String },     // "Allow"
    Declined,                             // "Do not allow", or the panel closed
    Refused { reason: PairRefusal },
}
pub enum PairRefusal { WrongCode, CodeUsed, NoCode, Version { side: UpdateSide }, TooManyPhones, BadDeviceKey } // tag "kind"

pub const PAIR_KEY_INFO: &[u8] = b"aichatrooms-pair-key/1";
pub const PAIR_KEY_SALT: Option<&[u8]> = None;      // RFC 5869: 32 zero bytes
pub const PAIR_KEY_SEED_BYTES: usize = 32;
pub struct PairingKeySeed(/* 32 bytes */);          // Debug shows no byte
pub fn pairing_key_seed(secret: &[u8; 32]) -> Result<PairingKeySeed, PairingKeyError>;
pub fn device_key_is_allowed(device_key: &[u8; 32], pairing_key: &[u8; 32], computer: &[u8; 32]) -> bool;
pub fn read_device_key(text: &str) -> Result<[u8; 32], HexError>;
```

- The pairing key: `pairing_key_seed` is the one derivation of the pairing key above. It gives the `okm` (the 32 bytes of the Ed25519 seed), because the crate has no `iroh`; issues 1.1 and 1.2 call `iroh::SecretKey::from_bytes(seed.bytes())`, test the public key of the test vector, and build no derivation of their own. The test of the crate has the test vector above (`okm`) and a second value: the secret of 32 bytes `ff` gives `6a1127508c156cc412a98956aef4e3f6c10b49529a969db630e83a466026946a`. `PairingText::parse` refuses a secret that is not exactly 32 bytes, and `PairingKeySeed` has no `Debug` of its bytes. `device_key` in `Hello` is the hex of the public key of the lasting device key of the phone. The computer refuses it with `BadDeviceKey` when it is not 32 bytes of hex, or when `device_key_is_allowed` is false: it is the public key of the pairing key or the key of the computer.

- `secret_matches` compares the secret in constant time. The `Hello` of a pairing carries the protocol and the app version, so that the computer refuses a phone of another minor version at the pairing, not only at the first connection.

### 8.2 The question is not in the webview

The core opens the question with the dialog plugin, from Rust, as it opens the save panel today. The same applies to the question "Turn on remote access?". No Tauri command, no bus tool, no argument, no variable and no link can answer. The default button is "Do not allow". When the phone goes away while the panel is open, the core cannot close the panel. A late "Allow" then does nothing, and a second panel says so.

Issue 1.1: the dialog plugin 2.9 has no option for the default button. The panel has the buttons `OkCancelCustom("Allow", "Do not allow")`, so that a close of the panel, Escape and each fault answer "Do not allow" (fail closed). On macOS the OK button ("Allow") can be the button of the Return key. The other order ("Do not allow" as OK) makes Escape answer "Allow", so issue 1.1 did not choose it. Section 24 lists it.

The question "Turn on remote access?" adds the warning of section 19.3 on Windows and Linux (by `std::env::consts::OS`, so no platform code). `src/remote/` has no provider name (section 4.2). **Changed by issue #598:** the catalog names the CLI. Each entry of `providers.json` can have `texts.remoteNote`, one case of the warning ("each allowed command of a Codex agent"). `state.rs` gives these texts to `RemoteService::start`, and `notices::other_system_warning` puts them after "on Full auto, after 'Allow once' or an 'Always allow' rule,". With the built-in catalog the result is the text of section 19.3, word for word (`tests/catalog_builtin.rs`). With no note, the text has the general words "each allowed command of an agent whose CLI runs allowed commands with no sandbox". The core gives the same text in the view (`RemoteAccessView.systemWarning`, `null` on macOS), and the settings page shows the text of the view, so the page and the question always agree.

### 8.3 A lost answer, and a phone that comes back

- A phone that the list holds can pair again. After "Allow", its new entry replaces the old one. (`vibe-code` refused this, and a phone that had lost its data was stuck.)
- A new entry has the mark "not confirmed" until the first connection on `aichatrooms/remote/1`, which proves the device key (section 8.1). An entry with no confirmation ends after 10 minutes. So a phone that lost the last answer leaves nothing behind.
- At most 8 phones.

### 8.4 Revoke

"Remove" next to a phone in the settings of the computer, with a dialog. The core removes the entry, writes the file, then closes the connection with `NotPaired`. No call whose list check runs after the change of the list in memory runs. The core changes that list right after it writes the file and the counter. A change whose checks passed before runs to its end, and its answer is not kept. The user can also remove the computer in the phone: it sends `Unpair` when it has a connection. With no connection, the entry in the computer stays, and the phone says so.

A paired phone can also take rights away (owner decision 5), each with the proof of section 16:

- "Remove another phone" (`RemovePhone`): for example a lost phone, from a second phone of the user.
- "Turn off remote access" (`TurnOff`): the computer closes each connection and stops the endpoint. Only a person at the computer can turn it on again.

**A lost phone while the user is away.** Only the computer can let a phone in. A user with one phone, who loses it while away, can do nothing until they are at the computer: the lost phone keeps its access, behind the lock of the phone and the app lock. The site page "The phone app" (`site/guide/phone.md`) says this, and tells the user to remove the phone at the computer as soon as possible.

### 8.5 Who can learn the IP addresses of the computer

`iroh` starts to look for a direct path between two devices during the connection. The `iroh` 1.7.0 documentation of `EndpointHooks::after_handshake` says: "NAT traversal starts before this hook runs, so a remote that a hook rejects may already have received this endpoint's direct addresses." So a check of the key after the handshake does not hide the IP addresses of the computer.

The source of `iroh` 1.7.0 also has `RouterBuilder::incoming_filter` (`src/protocol.rs`). It is called with the raw `Incoming` "before the TLS handshake completes", and for a connection through a relay `Incoming::remote_addr()` gives the relay and the endpoint ID that the relay saw. Its outcomes are accept, retry, refuse and ignore. The documentation does not say if the address exchange starts before this filter. A spike (issue S0, #518) decided this before issue 1.1, with two endpoints and a local relay in one process, and no public relay. The spike passed (see "The result of spike S0" below). So the computer uses the filter, by these rules:

- **The filter is only an early refusal. It is never the authorization.** The endpoint ID that the filter sees is the ID that the relay put on the packets. `iroh` 1.7.0 does not compare it with the key that the TLS handshake proves (the result, point 6). So each connection is allowed only by `Connection::remote_id()`, the key that the handshake proved, in `after_handshake` or in the handler, also when the filter accepted the connection. Section 8.1 says the same: the ID of the phone is always the key that the connection proved.
- **The filter decides by the endpoint ID that the relay saw and by the state of the pairing.** It does not decide by the ALPN: it cannot read it (the result, point 4), and the device chooses it.
- **A key in the list** passes the filter for each ALPN. The handler of `aichatrooms/pair/1` refuses it outside a pairing window (a paired phone can pair again by section 8.3, so it needs a code like a new phone).
- **The pairing key.** In the pairing window (section 8.1, step 4), the filter also accepts one key that is not in the list: the pairing key. It is an Ed25519 key that the computer and the phone both derive from the secret of the QR code (section 8.1 gives the exact derivation and a test vector). The phone connects for `aichatrooms/pair/1` with this key, on an endpoint only for the pairing, and sends the public key of its lasting device key in the pairing session (section 8.1). The pairing key passes the filter for the whole pairing window, also after a try used the code, so that a later device can get "already used" (section 8.1, step 4). The handler of `aichatrooms/pair/1` accepts a session only when `Connection::remote_id()` is the pairing key of the current pairing window: a relay that lies can put the pairing key on the packets of another device (point 6), and that device must not pair. The filter accepts no other unknown key, also in the pairing window. So a device that did not see this QR code gets no answer and no address, also in the pairing window.
- **Each other connection through a relay** from a key that is not in the list (and not the pairing key in its pairing window) is ignored, with no answer. This covers `aichatrooms/remote/1` from an unknown key (a removed phone too: it then says "The computer does not answer. If it removed this phone, pair it again."), and each connection for `aichatrooms/pair/1` from a key that is not the pairing key.
- **A connection with no relay** (`IncomingAddr::Ip`) holds no endpoint ID, so the filter cannot see the key. When `Incoming::remote_addr_validated()` is false, the filter returns `Retry`: the device must answer from its source address, so a false source address gets no handshake. A validated one is accepted (subject to the counts), and the key that the handshake proved decides. This is a stated limit (see the end of this section).
- **Each other kind of `Incoming`** (`IncomingAddr::Custom`, and each kind that a later `iroh` adds: the enum is `#[non_exhaustive]`) is ignored. The `match` has a `_` arm that returns `Ignore`.
- **The accept loop.** Issue 1.1 writes its own accept loop on `Endpoint::accept()`, in place of `Router`. The decision for each `Incoming` is the same as the filter of the spike: `Router` only calls `Incoming::ignore`, `refuse`, `retry` or `accept` with the verdict (`src/protocol.rs`, the loop of `RouterBuilder::spawn`). The own loop must set the ALPN list of the endpoint itself (`Endpoint::set_alpns`, or `Builder::alpns`), as `Router::spawn` does. Its own loop is necessary for the counts: with `Router`, a handshake that fails before the ALPN is known ends in `handle_connection` with a log line and never reaches the app (`src/protocol.rs`, `handle_connection`), so a count could not free its slot.
- **The counts.** The filter runs once for each QUIC Initial datagram (the result, point 5), so the computer counts connections, not calls:
  - **A slot.** Each `Incoming` that the loop accepts takes a slot. The slot is a guard in the task that runs the handshake and the key check. A slot of a stranger ends at the key check: when the handshake fails, when the key check refuses, when the key check accepts, or when the handshake does not complete in 10 s (a `tokio::time::timeout` around the handshake, which then drops it). So a stalled handshake frees its slot after at most 10 s, and no session holds a slot of a stranger.
  - **Tries of strangers.** A connection that the loop accepts and that is not from a key in the list by the ID that the relay saw (the pairing key, or a validated connection with no relay) is a stranger until the key check. It counts as one try when the loop accepts it. At most 20 tries in a minute in total, and at most 4 slots of strangers at the same time. Above a limit, the loop ignores each such `Incoming` until the minute ends or a slot ends. When the key check proves a key in the list (for example a paired phone on a connection with no relay), the connection moves to a slot of that key (below), and it gives back its try of a stranger and its try of the source address (issue #628): it was a paired phone, not a stranger. Only the key check gives a try back, after the handshake proved the key and the list holds it. A handshake that fails or does not complete, a key that is not in the list (a removed phone too), and a pairing session keep their tries. So the limits of the strangers stay as they are: a stranger at the same address as a paired phone still has 5 tries in a minute, and a flood of handshakes that never complete uses up the tries and the 4 slots as before. A paired phone is limited by the 2 slots of its key, not by the tries. A pairing session after the key check holds no slot: the pairing window allows one pairing, and each later session gets "already used" and closes.
  - **By source address.** A validated connection with no relay also counts against its source IP address (the address without the port): at most 5 tries in a minute from one address. The key check of a paired phone gives its try back (above). The loop cannot see the key before the handshake. So while strangers use up the tries of an address, again in each minute, a paired phone behind that address also gets no answer when it dials the direct address. An `Incoming` that gets `Retry` counts nothing.
  - **The Retry token and a connect over more than one route (issue #638).** Until a path is selected, `iroh` 1.7 sends each packet of a new connection on each route that it knows: the relay and each direct address. It keeps the routes that it learned from earlier connections while the state of that remote lives: 60 s after the last connection or dial to the computer, and each new dial starts the 60 s again. The computer answers the first packet that comes on a direct route with a `Retry`, and `noq` puts the source address of that packet (IP and port) into the token. The phone keeps the first `Retry` that comes and sends the next packet, with the token, again on each route. When a copy on another route (the relay, or a second direct address) reaches the computer first, the token names another address, and `noq` refuses the connection at once with the transport error `INVALID_TOKEN` (RFC 9000, section 8.1.2), before the accept loop sees it. The address in the token is necessary: it proves that the sender can receive at that address, and the count by source address depends on it. So the computer does not accept a token from another address. The phone does this (`remote/src/client.rs`, `IrohNetwork::dial`): after a connect that failed with `INVALID_TOKEN` (read from the type of the close, never from its text), it dials again at once, with no wait and no count of a failure, one time (`TOKEN_REDIALS`, 1; review of PR #642). A redial at once uses the same routes and can meet the same race, and each refused connect has a cost on the computer (below), so there is only one. When the second connect also fails so, it makes a new endpoint with the same device key, puts it in place of the old endpoint, waits until the old endpoint is closed, and dials once more on the same route. A close of the network during this change closes the new endpoint, which then takes no place. A new endpoint knows no learned route. The computer publishes only its relay (section 10), so a new endpoint finds the computer only by the relay: by the stored relay, or by the relay that the lookup gives. Then no `Retry` comes, and the phone passes the filter by its key. That also helps a paired phone while strangers use up the tries of its address (above): its endpoint then forgets the direct route. A dial thus has at most 3 connects and makes at most one new endpoint. When the connect of the new endpoint is also refused, the dial fails as a dial with no answer, and the link goes on by its rule of section 7.4 (the lookup after the relay, then the wait of `RETRY_FIRST` to `RETRY_MAX`); one try of the link thus has at most 2 dials, 6 connects and 2 new endpoints. Each refused connect has two costs on the computer, which no test shows (the forwarder of the race tests drops the late copies; review of PR #642):
    - **Two direct routes.** When the copy with the wrong token comes first, the copy with the right token still comes a little later. The computer accepts it as a validated connection, which can never complete because the phone left it. It holds a slot of a stranger for up to 10 s (`HANDSHAKE_LIMIT`), and it uses a try of a stranger and a try of its source address, which do not come back (no key check). So the refused connects of one dial, in a few ms, can hold up to 2 of the 4 slots of strangers for 10 s and use 2 of the 5 tries of the address in that minute.
    - **The relay and a direct route.** The relay copy of the first packets of each refused connect takes a slot of the key of the phone (the relay names the key), and the phone then leaves that handshake. After two refused connects, both slots of the key can be in use. The relay connect of the new endpoint then gets no answer until these handshakes end (10 s): the relay step of the link (5 s) fails, and the lookup step connects after about 10 to 13 s. So "the new endpoint passes the filter by its key" is true only after this wait. A take-over (below) does not help here, because a relay `Incoming` with both slots of its key in use is ignored before any key check. The new endpoint takes no new identity, writes nothing to the key store, and leaves no task of the old endpoint. A close with `INVALID_TOKEN` comes in an Initial packet with no protection, so a device on the path can send it too: it then makes the phone redial at once and make a new endpoint once in a dial, nothing more. The table of source addresses holds at most 256 entries; an entry ends one minute after its last try, and when the table is full the oldest entry goes.
  - **Keys in the list.** A connection through a relay from a key in the list (by the ID that the relay saw), and a connection whose key check proved a key in the list, take a slot of that key: at most 2 slots for each key, for handshakes and the session together. The session of a phone keeps its slot until it ends, and a new session of the same phone replaces the old one (section 10). Above 2, the loop ignores the `Incoming`. An honest relay labels only the real phone with its key; a relay that lies can use the key of a paired phone (point 6).
  - **The take-over at the key check (issue #638).** A phone that comes back fast (the app comes to the front, the network changes) can find both slots of its key in use: its old session, which the computer sees as lost only 20 to 25 s later, and a handshake that the phone dropped (for example the relay copy of a connect that went on by the direct route after a `Retry`), which holds its slot until the 10 s of the handshake end. Before issue #638 the computer then closed the new connection with code 0. Now a connection whose key check proved a key in the list, when that key has no free slot, takes over each other slot of that key: the slot of each handshake that did not end, of each connection that waits for its `Hello`, and of the session. Each of these ends at once: a handshake is dropped, and a connection closes with `Replaced`, as the replace of section 10 does after the `Hello`. The new connection then takes a slot. The rules:
    - Only the key check takes over, in `Slot::into_key`: after the handshake proved the key, and after the check that the list holds it. It is the same point where the connection gives back its tries of a stranger (issue #628). The take-over touches only the slots of the key that the handshake proved, never the key that a relay put on the packets. A relay that lies, a stranger, a removed phone (its key is not in the list: `NotPaired` first) and a pairing session (its slot ends at its key check, and it never calls `into_key`) cannot take over a slot, and the take-over gives them no try and no slot. The loop still ignores a third `Incoming` of a key through a relay before the key check: the take-over adds no slot, and after it the key holds one slot.
    - A slot that a newer connection took over never comes back. When its handshake completes after the take-over, its key check closes the connection with `Replaced` and takes no slot. A slot that ends after the take-over (a drop, the end of a session) frees nothing that the newer connection holds.
    - The old session ends as a lost connection does: its connection closes, its control stream, its calls and its lanes end through the same path as a break. So the ledger keeps the answer of each change of the old session, a running change goes on, and the phone sends each open change again on the new connection and gets the kept answer (section 6.4); the change runs one time. The budget of the call bytes (`CALL_BYTES_BUDGET` and the reserve of 64 KiB, `CALL_RESERVE_BYTES`) is one for each phone key, not for each session: a take-over makes no new budget, and the bytes of the old calls come back when those calls end.
    - Two devices with the same device key (a copy of the key by mistake; issue #599 refuses only two keys with the same short key) cannot push each other out in a loop: the old connection closes with `Replaced`, and a phone stops on `Replaced` (section 7.3) until the user asks or the app comes to the front. That is the rule of section 10 today, only earlier.
    - A phone that connects in a loop ends only its own connections. It holds at most 2 slots, as before.
    - A session that was taken over after its `Hello` came (review of PR #642): a closed connection of `noq` still gives the streams and the bytes that came before the close, so the old session can read its `Hello` after the take-over. Before its entry in the live list it checks the mark of the take-over, under the same lock as the entry. The newer connection sets the mark before its own entry, so the old session cannot replace the newer one: it closes with `Replaced` and makes no entry.
    - A removal that races with a take-over: the take-over ends only connections of the same key. The second list check before the `Welcome` closes the new connection with `NotPaired` when a removal came after the key check, and the removal closes each connection of the phone that is in the list of connections. The take-over adds no path around these checks.
  - The computer keeps no count for an `Incoming` that it ignores: an ignored packet costs nothing, and a count for each unknown key would fill memory with keys that cost nothing to make.
  - **The limit.** A device that can reach a direct address of the computer, a relay that lies, and a person who has the QR code of the current pairing window can use up the 20 tries of a minute, again in each minute, and so delay the pairing of the real phone for as long as they go on. The real phone then gets no answer and says "The computer does not answer". A device with no direct address, that did not see the QR code of the current pairing window, behind an honest relay, cannot do this: its packets never pass the filter.

If the spike had failed, the computer would refuse and count in `after_handshake` only, with the same counts.

**The result of spike S0 (issue #518, 29 December 2026).** The program is `spikes/remote-filter/` (`spikes/README.md`, "Run the remote filter spike (#518)"). It uses `iroh` 1.7.0 and `iroh-relay` 1.7.0 from crates.io (1.7.0 is the newest 1.7 version on that day), with the features `tls-ring-ml-kem` and `metrics` and no port mapper. One process starts a relay server of `iroh-relay` and the endpoints A (the computer) and B (the device). Each socket binds to 127.0.0.1. The endpoints use `RelayMode::Custom` with the local relay only, no address lookup, and a DNS resolver with only a closed port on 127.0.0.1. B dials A with the endpoint ID and the relay URL only. A has one direct address, `127.0.0.1:<port>`. The program looks for this address in each source that B has: `Connection::paths`, `Connection::path_events`, `Endpoint::remote_info`, the trace event `iroh::_events::qnt::init`, the QUIC frames `ADD_IPV4_ADDRESS` that B got, and the source of each datagram that B got over IP. `iroh` 1.7.0 has no watcher of the connection type (the `conn_type` of older versions); `Connection::paths` and `Connection::path_events` take its place. The names `RouterBuilder::incoming_filter`, `IncomingFilterOutcome` and `EndpointHooks::after_handshake` exist in 1.7.0 as section 8.5 names them. 5 rounds of each case ran on macOS (two runs of 5 rounds for `Reject` and the classic key exchange):

| Case | Connect of B | Bytes from A to B through the relay | B learned the direct address of A |
| --- | --- | --- | --- |
| The filter returns `Ignore` for B | no answer in 4 s | 0 | no, 0 of 5 rounds |
| The same, B with no post-quantum key exchange | no answer in 4 s | 0 | no, 0 of 5 |
| The filter returns `Reject` for B | "the server refused to accept a new connection" | 47 for each refusal, 1 or 2 refusals (47 or 94) | no, 0 of 5 |
| The filter accepts B (the control) | connected, then a direct path | about 9 600 | yes, 5 of 5, in each source |
| No filter, `after_handshake` rejects B | connected, then closed "not paired" | about 5 300 | yes, 5 of 5 |
| A relay that lies: the packets of B carry the ID of P, a key in the list; `after_handshake` allows only P | connected, then closed "not paired" | about 4 200 to 7 800 | yes, 5 of 5 (and 2 of 2 in a first run) |

1. **The filter is sufficient.** With `Ignore`, A sends no packet to B, through the relay or directly. With `Reject`, A sends one refusal in a QUIC Initial packet for each `Incoming` that it refuses. That packet holds no address. In both cases B has no direct address of A in any source. The source of `iroh` 1.7.0 and `noq-proto` 1.7.0 agrees: `Endpoint::ignore` sends nothing and `Endpoint::refuse` sends one Initial `CONNECTION_CLOSE` (`noq-proto` `src/endpoint.rs`, `refuse` and `ignore`, lines 732 to 816). Before the filter, no connection exists. `iroh` gives a connection its direct addresses only in `handle_msg_add_connection` (`src/socket/remote_map/remote_state.rs`, lines 387 to 452, `update_qnt_candidates`), and calls it only from `conn_from_noq_conn` (`src/endpoint/connection.rs`, lines 317 to 367), after the TLS handshake. The relay protocol sends a client no address. Check these places again before an update of `iroh`.
2. **The control works.** When the filter accepts B, B learns the direct address of A in each source, and the connection moves to the direct path. So the spike can see a leak.
3. **`after_handshake` is too late**, as the `iroh` documentation says. A registers the connection, and sends its direct addresses in `ADD_IPV4_ADDRESS` frames, before the hook runs. In each round B got the frame, and also got a datagram from the direct address of A, before the close. `Endpoint::remote_info` and the paths of B did not show the address after the close. Only the frames and the datagrams showed it, so a check of the public API alone misses this leak. Also, B can name its own address in a `REACH_OUT` frame. A then sends a probe from its UDP socket to that address, so the receiver sees the address of A even with no `ADD_IPV4_ADDRESS` frame (seen in one round of the first run of the relay case).
4. **The filter cannot read the ALPN.** `Incoming::decrypt().alpns()` gave `None` for each call when B used the default post-quantum key exchange: the TLS ClientHello is 1 588 bytes and needs two QUIC Initial datagrams, and the `Incoming` holds only one of them. Its documentation says that it "is not guaranteed to succeed if the ClientHello spans multiple packets". With a classic key exchange (a ClientHello of 367 bytes), it gave the ALPN for 3 to 5 of 4 to 6 calls in each round. Also, the device chooses the ALPN that it offers. So the ALPN is no basis for a filter rule.
5. **The filter runs once for each QUIC Initial datagram**, also for the second half of a ClientHello: after an ignore or a refusal, `noq` forgets the `Incoming`, so the next datagram makes a new one. With `Ignore`, one connect of B called the filter 4 to 6 times in 4 s (B sends its Initial again). With `Reject`, the filter ran 1 or 2 times.
6. **A relay that lies gets the addresses through the filter.** The relay server of `iroh-relay` is honest: it labels each packet with the key that the client proved at the relay handshake (`handle_frame_send_packet` uses `guard.endpoint_id()`). The spike makes the effect of a relay that lies on 127.0.0.1 with no change of the server: a relay client with the key of P, a paired phone, carries the packets of B, which has its own key, to A and back (`spikes/remote-filter/src/liar.rs`, a custom transport of `iroh`). The filter of A saw the ID of P and accepted it. The TLS handshake proved the key of B: the verifier of `iroh` checks no client certificate beyond its signature (`src/tls/verifier.rs`, `verify_client_cert`), and no step compares it with the ID of the relay. A then sent its direct addresses, and only after that did `after_handshake` refuse B. So a relay in the relay map of the computer (the public relays, or a relay of the user) that does not follow the protocol can let a device of its choice learn all the direct addresses of the computer (LAN, IPv6 and public), at any time while remote access is on, with no pairing code. A relay that follows the protocol cannot do this. An `iroh` check that the relay ID equals the proved key before the connection registers would close this gap; ask the `iroh` project for it.

The relay server sees the address of A (and of B), as section 19 says. That is not a leak to B.

What the spike does not prove:

- Only loopback IPv4 addresses existed, and A had only one direct address. A had no IPv6 socket, so the path of `ADD_IPV6_ADDRESS` never ran. The spike did not run on a real network: no LAN address, no public address from QAD, no NAT traversal, no public relay and no lookup service. The proof that nothing leaks with `Ignore` comes from the count of packets (A sends nothing to B) and from the source places of point 1, and that does not depend on the kind of address. This is a conclusion, not a test on a real network.
- It ran only on macOS, only with `iroh` 1.7.0. A later `iroh` can change the order of the steps. Run the spike again, and read the source places of point 1, before an update of `iroh`.
- Two sources read the trace text of `iroh` and `noq` 1.7.0 (the frames and the datagrams). A change of that text makes these sources empty, not wrong: the control shows it.
- The relay that lies is made from a relay client with the key of P. It shows what A does with such packets; it is not a changed relay server. The pairing key, the counts and the rules above are design, not tested: issue 1.1 tests them.
- B tried for 4 s only. A device that tries for minutes was not tested. The outcome `Retry` was not tested in the spike, also not for a connection with no relay; the source address check of `Retry` rests on the documentation of `IncomingFilterOutcome::Retry` and on the tests of `iroh` 1.7.0 (`addr_retry_then_validated` in `src/protocol.rs`). The own accept loop, the slots and the time limit of 10 s are design.

In each case the user text says the true limit (section 19.3): while remote access is on, a device that knows the public key of the computer can learn its IP addresses. The QR code holds the key, and the lookup service gives the relay under the key. So such a device can be a removed phone, a person who saw the QR code, and the companies that run the relay and the lookup service. With an honest relay, the filter and the pairing key stop the first two groups: a device that has no key in the list and did not see the QR code of the current pairing window gets no answer. Three limits stay. A device that can already reach a direct address of the computer (for example a removed phone on the same network) passes the filter and learns its other addresses, at any time while remote access is on. A relay that lies can let any device through (point 6). A person who sees the QR code in its pairing window can pair, and so learns the addresses, as before. The filter does not change the user text. A device that connects directly already knows one address.

**What issue 1.1 built.** `src-tauri/src/remote/endpoint.rs` has the accept loop on `Endpoint::accept()` and the counts as named constants with tests: `HANDSHAKE_LIMIT` (10 s), `COUNT_WINDOW` (1 minute), `STRANGER_TRIES` (20), `STRANGER_SLOTS` (4), `KEY_SLOTS` (2), `SOURCE_TRIES` (5) and `SOURCE_TABLE_MAX` (256). `Limits` holds the time limits; a test makes them shorter, so no test waits 10 s or 5 minutes. The decision of each `Incoming` (`Gate::decide`) takes the time as an argument. Points that the text above leaves open:

- A pairing session whose `remote_id()` is not the pairing key of the current pairing window closes with code 0 and no frame (section 7.4: a pairing connection has no close code). The code stays unused, so the real phone still pairs. A connection on `aichatrooms/remote/1` whose `remote_id()` is not in the list closes with `NotPaired`. **Changed by issue #638:** a key with no free slot takes over the slots of that key (above); before, the computer closed the new connection with the code 0. The computer no longer sends the code 0 on `aichatrooms/remote/1`. A phone that gets it (from a newer computer, as any code that it does not know) shows "The app on the computer closed." and "Trying again…", and tries again by its usual rule (section 7.3). "Turn off" and "Reset" close each phone connection with `RemoteOff` before the endpoint closes; the stop of the app and a change of the own relay close with `Stopping`.
- A wrong secret, a refused device key, another version and a ninth phone use the code and set the step `ended` with the reason, but the pairing window stays open until its end of section 8.1, step 4, so that each later session gets "already used". Only the answer of the panel, "Cancel" or the 5 minutes end the window.
- The end of a pairing window (the answer of the panel, "Cancel", the end of the 5 minutes, "Turn off", "Reset") zeroes the secret and the text of the code and forgets the public pairing key. The counts of the gate for the tests (`ignored`, `retried`, `accepted`) count what the loop did with each `Incoming`, not what the filter decided: a test of "no answer" thus fails when the loop refuses in place of ignoring.
- The relay URL in the QR code is the own relay, or the home relay of the endpoint when it is known at the start of the code; else the text has no `r`.
- In the tests, eight pairings from 127.0.0.1 in one minute pass the limit of 5 tries from one source address: the limit works as designed, and the test of the ninth phone writes eight phones into the file.

## 9. Settings, the key, and who can turn it on

### 9.1 The settings

```rust
pub struct RemoteAccessView {       // to the UI of the computer only
    pub state: RemoteState,         // Off, Starting, On, Failed { reason }
    pub checked: bool,              // issue #599: the values below are the stored ones
    pub system_warning: Option<String>, // issue #598: the warning of 19.3, None on macOS
    pub start_at_login: bool,       // issue #624: what the OS says
    pub start_at_login_unknown: bool, // issue #624: the OS did not answer the last read
    pub stay_awake: StayAwake,      // Never, WhileAgentsWork (default), WhileRemoteAccessIsOn
    pub own_relay: Option<String>,  // https URL
    pub phones: Vec<PairedPhone>,   // name, paired at, last seen, connected now, confirmed
    pub pairing: Option<LivePairing>, // the QR text, the end time, the step
}
```

**Changed by issue #599.** `checked` is `true` when the core checked the settings file in this run, or when no file exists (then the core keeps a change of "Keep the computer awake" or "Own relay" in memory and writes it at the first "Turn on"). It is `false` while a file exists that the core did not check: then the view holds default values, and the page shows neither control, with the sentence "“Keep the computer awake” and “Own relay” show when remote access turns on. Only then does the app read their stored values." So with no file, a user can set an own relay before the first "Turn on". `system_warning` is the text of section 8.2 (issue #598).

The argument of `set_remote_access` (issue 0.2, in `src-tauri/remote/src/view.rs`) is one change for each call, so that a save of one switch never writes an old value of another one:

```rust
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum RemoteAccessChange {
    TurnOn, TurnOff,
    StartAtLogin { on: bool },
    StayAwake { value: StayAwake },
    OwnRelay { url: Option<String> }, // none: the public relays
    Reset,                            // the core asks first, in a panel of the OS
}
```

The core reads the file before the core exists with `remote::settings(data_dir) -> RemoteSettings` (with a limit of 2 s; a fault or the limit means "off"). Issue 0.2 gives a stub that always says "off"; issue 1.1 reads and checks the file (section 9.2). The read must not block the async thread: issue 1.1 does the file read and the key store in a blocking task, else the limit of 2 s cannot work.

**Changed by issue 1.1.** `remote::settings` reads only the file, in a blocking task, and does not touch the key store. The key store can ask the user and wait (sections 9.4 and 9.5); with the limit of 2 s, a question of the keychain would turn remote access off for the whole run. So the check of section 9.2 runs when the service starts, in the state `Starting`, in a blocking task with no lock held, as section 9.4 says. The result goes into the state only after the read, under the lock of the changes, and only while the state is still `Starting` and no other change checked the file in the meantime: a "Turn off", a "Reset" or a "Remove" does not wait for a panel of the keychain at the start. The mark "off" (section 9.2) wins over the file: with it, `remote::settings` gives `on: false` and `start_at_login: false`, and the start does not read the key store. The fields of `RemoteSettings` (`on`, `start_at_login`, `stay_awake`) are what the file says, not checked: issue 2.3 can read them for `--hidden` as a claim. A file that does not read gives `failed { settingsChanged }` with no access to the key store. Each other rule of issue 1.1:

- The page shows the phones and the switches of a file only after its check. At a start with remote access off, the app does not read the key store, so the page shows no phones until a change needs the check (for example "Remove", or "Turn on").
- With no file yet, a change of "Keep the computer awake" or of the own relay stays in memory until the first "Turn on" writes the file: the keys are made only then (section 9.4). "Start at login" while remote access is off gives `conflict` (section 13.2); the check of the state and the write are under one lock, so a "Turn off" cannot come between them.
- "Turn off" always turns remote access off for this run. Its effects come at once, with no wait for another change; its answer can wait (section 9.4, "The lock of the changes"). For the next start it first writes the mark "off" (section 9.2), which needs no key store, then the signed file with `on: false` and `start_at_login: false` when the file is checked and says on. It answers success only when one of them holds for the next start; else it answers `io` ("Remote access is off now, but the app could not save it. It can turn on again at the next start."). When another change holds the lock and the mark holds, "Turn off" answers success at once, and the signed file follows when the lock is free. A file that was not checked (a fault of the key store at the start) stays as it is, and the mark holds.
- "Own relay" writes the file and starts the new endpoint under one lock, and the endpoint binds only while the state is `starting` or `on`: a "Turn off" at the same time never leaves an endpoint.
- The format of the file: `{"settings": {...}, "mac": "<hex>"}`. `settings` has `format` (1), `counter`, `on`, `startAtLogin`, `stayAwake`, `ownRelay` and `phones` (`key` is the full public key in hex, `name`, `pairedAt`, `confirmed`). The MAC is HMAC-SHA-256 with the file key over the bytes `aichatrooms-remote-settings/1\n` and `canonical_json(settings)` (section 7.2), so the layout of the file does not count. A file over 256 KiB does not read. `remote-seen.json` holds the last seen time of each phone by its full key, with no check.
- `RemoteAccessView::start_at_login` shows the stored value. Issue 2.3 shows what the OS says (section 13.2).

Issue 0.1 built these types in `src-tauri/remote/src/view.rs`, with TypeScript bindings: `RemoteState` (`off`, `starting`, `on`, `failed { reason }`, with the tag `kind`), `StayAwake` (`never`, `while_agents_work`, `while_remote_access_is_on`), `PairedPhone { key, name, pairedAt, lastSeen, connected, confirmed }` (`key` is the short key, the first 8 hex characters), `LivePairing { text, endsAt, step }` (`Debug` hides `text`) with `PairingStep` (`show_code`, `asking { phoneName, digits }`, `paired { phoneName }`, `ended { reason }`), `LinkState` of the phone (`connecting`, `connected { relayed }`, `retrying { reason, nextTryAt }`, `stopped { reason }`), `UpdateSide`, and `Reason`: the one closed list of why something does not work, on both sides, with the sentence of this design in the comment of each kind. `SurfaceView` (`surface_view()`) is the surface as a list for the UI of section 4.3. A time is milliseconds since the Unix epoch. A new kind of `Reason` is a change of the snapshot (section 7.5).

They are not in the database, because remote access must know them with no core, and because the file has a check. The file is `<data dir>/remote.json` with mode 0600. The core writes a new file and then renames it.

### 9.2 The check of the file

Each program of the same OS user can write to the data directory. So a changed file must not turn on remote access or add a phone. The check holds only while the key of the check stays secret; on Windows and Linux it does not stay secret from a program of the same user (section 9.6):

- The file has a counter and an HMAC-SHA-256 over all of its content. The key of the HMAC is in the key store of the OS, next to the counter.
- A write puts counter + 1 in the file, then in the key store. A read accepts the counter of the key store or one more (a write that was stopped between the two steps). An older counter is a copy of an old file, and the core refuses it.
- Fields that change often are not in this file: "last seen" and "connected now" are in memory and in `remote-seen.json`, with no check. So a connection does not write the signed file or the counter. The mark "confirmed" is in the signed file: it changes one time for each phone.
- A missing file means "off". A file that the core cannot read, or that fails the check, also means off, with the reason "The settings of remote access changed outside the app.". The core does not replace the file by itself. "Reset remote access" (with a panel of the OS) makes a new file and a new key, and each phone must pair again.

What issue 1.1 added (fix round 1 of PR #584):

- **The mark "off"** is the file `<data dir>/remote-off` (mode 0600, the bytes `off\n`; only its presence counts). It has no check, because it can only turn remote access off: a program that writes it can do no more than "Turn off". The start reads it before `remote.json` and before the key store; when the app cannot tell if it exists, it counts as present (fail closed). "Turn off" and "Reset" write it before each other step. Only "Turn on" removes it, after its check and after the write of `on: true`, and only when no "Turn off" came in the meantime (section 9.4). When the removal fails, remote access does not turn on: the answer is `io` with the text "Remote access did not turn on: the app cannot remove the file "remote-off" in its data folder, and while that file is there, remote access stays off. Remove the file or folder "remote-off", then try again.", and the state is `failed { endpointFailed }`. `Reason` has no kind for this case: the text of the answer says why and what to do. "Reset" does not remove the mark. A program of the same user that deletes the mark can bring back only a file that passes the check: an old copy is refused by its counter, but see the limits below.
- **A counter that the key store does not take.** The file then has counter + 1 and the key store the old counter, so the copy of the file before the change still passes the check. The state remembers it ("store behind"). The next write first gives the key store the counter of the file; when that fails again, the new file keeps the counter of the file now (still "store + 1"), so that the file stays valid. A change that removes a phone or turns remote access off then answers `io` ("The change is in effect, but the key store did not save it. An older copy of the settings could undo it. Try the change again."); the change itself stays in effect (the phone is out, the connection is closed). Each other change answers success, and the next start repairs the counter, as for a write that was stopped between its two steps.
- "Reset" deletes the files, then the two entries of the key store, also when the delete of the files failed, and clears both keys from memory also when a step fails.

The limits of the mark and of the counter. Each limit needs a program of the same OS user that writes the data directory (the threat of this section) and a fault of the key store at the time of the change. Without the key store, the app cannot close them. In each case the user got an error or saw a failed state:

- A "Turn off" after a failed check at the start holds only by the mark: the signed file still says on and passes the check. A program that deletes the mark turns remote access on again at the next start.
- After a counter that the key store did not take, the copy of the file before the change passes the check until the next start or the next write repairs the counter. A program that puts that copy back before then brings back what the change removed (a phone, or "on" when it also deletes the mark).
- After a "Reset" whose delete of the keys failed (`failed { keyStoreRefused }`), the old keys are still in the key store. A program that puts an old copy of the file back before the next "Turn on" brings back its phones.

### 9.3 The exception to "the app stores no credentials"

This changes a rule of `AGENTS.md`, so the owner decides it (decision 4). **Decided by the owner on 29 December 2026: yes, as `vibe-code` does, and only for the keys of remote access.** Issue 0.1 wrote the text into `AGENTS.md`. The text for `AGENTS.md` and for PRD D3 and 12:

> The app stores no credentials, with one exception (#486, owner decision 4): the keys of remote access. The desktop app stores its own device key and the key that checks `remote.json`. The phone app stores its own device key. They are only in the key store of the OS (the macOS Keychain, the Windows Credential Manager, the Secret Service on Linux, the Android Keystore, the iOS Keychain). The app never logs, shows or exports them and never gives them to a child process. The app never stores a login, an API key or a token of a provider.

### 9.4 The key store

- Two entries for each data directory: the device key, and the file key with the counter. A write of the counter never rewrites the device key. The core makes them when the user turns on remote access for the first time, and only when the store says that no entry exists. A store that is locked or not there gives an error, never a new key. Issue 0.1 built the rule in `src-tauri/remote/src/identity.rs`: the trait `KeyStore` (`read`, `write`, `delete`, `name`) with the entries `DeviceKey` (32 bytes) and `FileKey` (the 32 bytes of the key, then the counter as 8 bytes, big endian), the faults `Passing`, `Locked`, `Refused` and `NoStore`, and the functions `load_or_make_device_key`, `load_or_make_file_key`, `write_counter` (it writes only `FileKey`) and `forget_keys` (only for "Reset remote access" and "Start again on this phone"). An entry of another length is `Unreadable`, and the app does not write over it. `MemoryStore` is behind the feature `test-support`, so an app build does not have it.
- The crates: `keyring` 4 with its native store for each system: the macOS Keychain, the Windows Credential Manager, and the Secret Service on Linux (not the kernel key store, which does not keep a key after a restart). The phone app: on iOS the Keychain with "this device only"; on Android a key that the Android Keystore wraps, as in `vibe-code` (`keyring` 4 has an Android store; it is not verified that it uses the Keystore in this way, section 24).
- The read runs in a blocking task with no lock held. The state stays `Starting`, and the page says "Your computer can ask for your permission to use the key.". The shutdown of the app does not wait for this task: it drops its result. A blocking task cannot be stopped, and the task holds no lock.
- **The lock of the changes** (the fixes of R2-P2-1 of the review of PR #584 and of the review of PR #595). The changes that write the settings ("Turn on", "Reset", the switches, "Remove", a new phone, the first connection of a phone, the sweep of phones that did not connect) hold one lock, so that two of them never write the file at the same time. A change can hold it for a long time: "Turn on" while the OS asks the user or the key store asks, "Reset" while its panel is open, and each change while the key store asks for the write of the counter. Each change that takes the lock runs as a task of its own, and its caller waits for the end of that task: a caller that is aborted (a phone session that "Turn off" closes) or that drops the future never cuts a change in the middle of its write. So the file, the counter of the key store and the state in memory always agree, two writes never run at the same time, and no two files get the same counter. The rule for the callers:

  > The effects of "Turn off" (from the page, the tray or a phone) never wait for the lock of the changes: the state `off`, the end of the pairing window, the mark "off", and the close of each phone connection with `RemoteOff`. Its answer can wait: for its own signed write (and so for a panel of the key store) when the lock is free, and for the lock when the mark was not written. So run the "Turn off" of the tray and of a phone in a task, and give each call that waits for its answer a time limit. `RemoteService::stop` (and so `RemoteAccess::stop`, the shutdown of the core and its abort) never waits for the lock. The stop for an update must call it. A "Turn off" wins over each "Turn on" that was called before it. A "Turn on" takes the count of "Turn off" at its call, before it waits for the lock. While it waits for the lock or while the OS asks the user to allow it, the state does not change; while it waits for the key store, for its write or for its endpoint, the state is `starting`. A "Turn off" at any time after the call wins: the "Turn on" answers `conflict` ("Remote access stays off: it was turned off while it turned on."), asks no question when it did not ask yet, removes no mark and binds no endpoint. An endpoint of that "Turn on" that fails to start does not change the state `off` to `failed`. It can still have read and checked the file: then the page shows the phones of the file, with "on" and "Start at login" off, and the key store can get the counter of the file. When the "Turn off" came during the write of the "Turn on", the file says on until the later write of the "Turn off" makes it say off; the mark holds in that time. A "Turn on" answers success with the state `on`, with the state `failed` when its endpoint did not start, or with the state as it was when the user did not allow it: show the state of the answer and of `remote_changed`, not "on".

  The later write of a "Turn off" does nothing when a "Turn on" came after that "Turn off" and wrote the file (also when its endpoint then failed): the next start then tries again. After a "Turn off", each write and each check of the file put `on: false` and `startAtLogin: false` into memory, until a "Turn on" writes the file again; when the write of that "Turn on" or its removal of the mark fails, the "off" holds again. The endpoint binds only while the state is `starting` or `on`. A phone that is confirmed gets its `Welcome` with no wait for the lock.
- A failure that can pass (the service does not answer) is tried again up to 5 times. A refusal of the user is final until "Try again".
- The map of the faults of `keyring` 4.2 (issue 1.1, read in the source of the versions in `Cargo.lock`: `keyring` 4.2.0 with `keyring-core` 1.1.1, `apple-native-keyring-store` 1.0.3 (store `keychain`), `windows-native-keyring-store` 1.1.0, `zbus-secret-service-keyring-store` 1.0.1). `remote::identity::fault_of` builds it, by `std::env::consts::OS`, and a unit test checks each row with errors made in the test (no test touches a key store):

| Error of `keyring` | What the store of each OS gives it for | Fault | State of the page | Tried again |
| --- | --- | --- | --- | --- |
| `NoEntry` | no such entry (each OS) | none: "no key" | (the rule of 9.4: make the key only on "Turn on") | no |
| `NoStorageAccess` | macOS: -61, -25244, -25291 (not available), -25292 (read only), -25294, -25295, -25299. Windows: `ERROR_NO_SUCH_LOGON_SESSION`. Linux: the collection is locked, no result, a prompt that the user dismissed | `Locked` | `failed { keyStoreLocked }` | no |
| `PlatformFailure` on macOS | each other code: also "Deny" in the panel (-128, `errSecUserCanceled`), -25293 (`errSecAuthFailed`), -25308 (`errSecInteractionNotAllowed`) | `Refused` | `failed { keyStoreRefused }` | no: one "Deny" gives one panel |
| `PlatformFailure` on Windows and Linux | each other error of the Credential Manager or of the Secret Service (for example no D-Bus) | `Passing` | `failed { keyStoreFailed }` after 5 tries | yes, up to 5 times, 200 ms apart |
| `NoDefaultStore`, `NotSupportedByStore` | the store of the OS did not start (for example no Secret Service) | `NoStore` | `failed { noKeyStore }` | no |
| each other error (`BadEncoding`, `BadDataFormat`, `TooLong`, `Invalid`, `Ambiguous`, ...) | | `Refused` | `failed { keyStoreRefused }` | no |

  A `PlatformFailure` on macOS that could pass (a busy keychain) thus also ends as "refused"; "Try again" reads the store again. The map is read in the source, not run on any OS (section 24).
- Each start writes one log line with the result and no key data.
- **A debug build never uses the key store of the OS.** It keeps the key in `.dev-data/remote-dev-key` (mode 0600). A dev build has a new signature at each build, so macOS would ask each time, and no agent of this project may touch the key store of the machine. The release build does not contain this code. Tests use a store in memory. Only `state::start` makes the real store, and a test checks this.
- Linux with no Secret Service: remote access cannot turn on, and the page says why.

### 9.5 macOS asks again after an update

The release has an ad hoc signature, which changes with each build. macOS then treats the new version as another program: it can ask for the password at the computer before the new version reads the key. The phone cannot connect until a person answers. The same signature problem can ask again for the access to the folders Documents or Desktop.

**A fixed certificate.** A certificate that the owner makes himself, with no Apple account, can perhaps remove the question. The updater design (#485, PR #501) owns its spike, its issue and its owner decision. This design does what follows in each outcome:

- **It works**: an update does not ask for the key. The phone connects again after the restart, as after each restart.
- **It does not work**: after each update the question blocks the phone until a person answers at the computer. The update dialog says so (below), and the site page "Remote access" (`site/guide/remote-access.md`) says it.

**Who restarts.** An update starts only at the computer (section 5.4). But the updater can wait: "Restart when they finish" restarts the app when the agents end their turns, and the person can be gone at that time. The phone then shows:

1. Before the restart: the close code `Stopping` with the reason "update", and the sentence "The app on the computer restarts for an update."
2. After it: the normal tries. After 2 minutes with no answer, on a macOS computer with the ad hoc signature: "The computer does not answer. After an update, macOS can wait for a person to type the password at the computer."

What this design needs from the updater is in section 22.1.

### 9.6 What an agent and other programs can do

The app gives an agent no path to pair a phone or to turn on remote access:

| Path | Answer |
| --- | --- |
| Bus tools | No tool for remote access exists. An architecture test keeps `bus_mcp/` away from `crate::remote` |
| Text in a message, a tool result, a file | The webview shows it as text. The question of a pairing is not in the webview |
| Environment, arguments, a file of the repository, a link | Not read for remote access |
| `remote.json` | Refused when the check of section 9.2 fails |

The OS is a different matter. It decides what a program of the same OS user can do:

| A program of the same OS user can | macOS | Windows and Linux |
| --- | --- | --- |
| Read the two key store entries | Only after the user allows it in a question of the OS | **Yes**, with no question |
| So: write a `remote.json` that passes the check, with remote access on and a device of its choice. The next start of the app accepts it | No | **Yes** |
| So: act as the computer toward the paired phones, with the device key | No | **Yes** |
| Press "Allow" in the panel of a pairing | Only with the Accessibility permission, which the user gives in the settings of the OS | **Yes** on Windows and on Linux with X11. Usually not on Linux with Wayland |

Which programs these are: each program that runs as the OS user of the app with no sandbox. For an agent this is each command that runs with no sandbox:

- each command of an agent on Full auto,
- a command after "Allow once" or after an "Always allow" rule, also a wide rule of #499,
- each allowed command of a Codex agent, which runs with no sandbox (PRD 6.4 and 12),
- each program that such a command starts.

A command in the sandbox of Ask or Edit in worktree, and the key store on Linux (D-Bus) and Windows (the Credential Manager). Issue 5.1 (31 December 2026) read the source of codex-cli 0.177.4, the version of the live runs (tag `rust-v0.177.4` of `openai/codex`). It ran nothing:

- Claude Code: the app gives no sandbox of the OS on Ask or Edit in worktree. A command runs only after a request or an allow rule, and then with no sandbox, so it is in the list above.
- Codex on Linux, with the sandbox `read-only` (Ask) or `workspace-write` (Edit in worktree) and `networkAccess: false` (`drivers/codex/protocol.rs`): the command runs in a network namespace of its own (`--unshare-net` of bubblewrap, `linux-sandbox/src/bwrap.rs`), and a seccomp filter refuses each `connect` call, of each socket family (`linux-sandbox/src/seccomp.rs`, mode `Restricted`). With a network proxy in the Codex settings of the user (mode `ProxyRouted`), the filter refuses each Unix socket unless those settings allow all Unix sockets. So by the source, unless those settings allow all Unix sockets, such a command cannot open a connection to the session bus of D-Bus, and thus cannot reach the Secret Service.
- Codex on Windows: the sandbox comes from the setting `windows.sandbox` of the Codex settings of the user. The app does not set it. With `elevated`, the command runs as a separate local user that Codex makes, so the Credential Manager of the user is not its own. With `unelevated`, the command has a restricted token of the same user with `WRITE_RESTRICTED`, which restricts only writes (a comment of `windows-sandbox-rs/src/lib.rs` says so), so a read of the Credential Manager of the user is probably allowed. With no setting, `core/src/config/windows_sandbox_config.rs` chooses no Windows sandbox (`SandboxType::None`), or the sandbox `mxc` when Codex prefers it. The check did not read what Codex then does with the command, or the sandbox `mxc`. So on Windows such a command can be in the list above.

Not verified: no run on Linux or Windows. CI has no Codex CLI and no login, the check needs the real sandbox of the CLI, and no agent of this project may start a real CLI for it. A later version of Codex can change each point. Section 24 lists it.

So on Windows and Linux the promise is weaker: the app gives an agent no path, but the OS does not stop the programs of the agent. Such a program can already read the database and the files of the user, and can open its own way in from the internet (PRD 12). Remote access gives it a way in that is ready to use. Section 9.7 makes such a change visible, and section 19.3 tells the user before the switch goes on. **Decided by the owner on 29 December 2026:** remote access ships on Windows, Linux and macOS in `v0.2.0`, with this limit stated. The owner read the limit before the decision. Owner's words: "ship remote access on windows, linux and mac".

Issue #431 is done before the release and makes the data directory more private for the agents. This design does not depend on it.

### 9.7 Signals for the user

These do not stop a program, but they make a change visible:

- **At each start of the app with remote access on**, a desktop notification: "Remote access is on. Paired phones: 2. The newest: <name>, paired on <date>." The notification switches of the settings do not turn it off.
- **At the first connection of each phone**, a desktop notification: "<name> connected for the first time."
- **To each connected phone**, a `Notice` when another phone connects for the first time: "A new phone connected to <computer>: <name>." The user then can remove it from the phone (section 8.4).
- The list of phones shows "paired on" and "last seen". The log has one line at the level info for each change of the list and each first connection, with the short key of the phone and no other data.
- Two key store entries (section 9.4), so a write of the counter never rewrites the device key.

## 10. The network

- `iroh` 1.7 (1.7.0 is of 10 December 2026; it needs Rust 1.91, we have 1.100.1). Default features off; turn on the TLS feature with the post-quantum key exchange (`tls-ring-ml-kem`) and leave out the port mapper, so that the app does not change the router of the user.
- The computer publishes its relay, and not its IP addresses, in the lookup service of `iroh`, under its public key. The phone finds the relay there when its stored one does not work. The phone publishes nothing: its endpoint has no publisher.
- The computer has at most one connection for each phone. A new one replaces the old one.
- Off means off: no endpoint, no socket, no lookup, no relay. A test checks it.
- Only the settings page and the log say the relay URL. No log has a full public key above debug level: it shows the first 8 characters.
- macOS 15 can ask for the access to the local network, and the Windows firewall can ask at the first start. The page tells this before the user turns on remote access. When the user refuses, a relay still works.

## 11. Two screens that change the same thing

### 11.1 The missing events

Eight kinds of data change today with no event, because only one screen exists. One new event tells them all:

```rust
// `data://changed`
pub struct DataChanged { pub part: DataPart }
pub enum DataPart {
    AgentDefaults, RoomDefaults, Notifications, Providers,
    RepoTrust, ApprovalRules, Templates, Worktrees,
}
```

The command sends it after its write. It holds no value: a screen that shows the part reads it again.

Issue 0.2 built it. The payload is `{ "part": "<snake_case name>" }`. A command calls `Core::data_changed(part)` only after its write succeeded; a write that fails sends no event. The commands of each part: `set_agent_defaults`; `set_room_defaults`; `set_notification_settings`; `set_api_key_fallback` and `set_provider_settings` (after the write of the settings, also when the release of a key route after it is late); `set_repo_trust` (only when it writes: "not trusted" for a folder that does not exist writes nothing); `answer_approval` with "Always allow" and `revoke_approval_rule`; `save_template` and `delete_template`; `delete_worktree`.

"Always allow" (#577): the supervisor answers `answer_approval` with `Ok` only when the store wrote the answer, with the rule in the same row. So the command sends the event only for a rule that exists. A store that does not write the answer gives the error `database` with a text for the human: the agent did not get the answer, the app kept no rule, and the request is still open. The actor opens the request again in the same step, before the reply, with no back-off: the human is the retry. The approvals tray shows it after "The answer was not sent: ". The phone gets the same command answer. A request whose row ended first gives `NotAnswerable` (`invalid`). The actor never writes a rule later on its own: a new answer of the human writes the rule, with its own command and its own event.

### 11.2 The rules

- The last write wins, as today with one window, with one exception: the permission preset.
- **The preset is compared before the write** (decided by the owner on 29 December 2026: the fix of the review of PR #502 is accepted). `edit_member` and `set_agent_defaults` write the whole `AgentSettings` and `AgentDefaults`, the preset too. So a form that was open while another screen changed the preset could write the old preset back, also Full auto. Thus each of these two commands gets an argument with the preset that the form loaded (`expectedPreset` on the wire, `expected_preset` in Rust; for `set_agent_defaults` also for each role). The core compares it with the stored preset in the same write. When they differ, the core writes nothing and gives the new error kind `conflict` with "This changed in the meantime. Look at the new values and try again." (the review of PR #516 changed the text of "This changed on another device. Look at the new values and save again.", because the conflict also comes on one desktop with no phone) The switch of #500 has the same rule (section 16.3). This also holds on the desktop alone: each save of the preset by another form or window between the read of a form and its save is a change. (The switch of #500 writes the flag of the room, not the preset of an agent, so it does not make the compare of `edit_member` fail.) Issue 1.3 owns this rule, in the core and in the UI.
- A page that shows a value reads it again at its event and at `core://resync`.
- A form that the user changed keeps the text of the user. It shows "This changed while this form was open." with "Use the new values" (issue 1.3 changed the text of "This changed on another device.", because the other form can be on the same desktop). A save writes only what the form writes today.
- An approval, a decision and a question of a closed room are decided one time by the core. The second screen gets the error of today and shows the result.
- `mark_room_read` is one state for all screens. A screen marks a room as read only while a person can see it: on the desktop when the window has the focus and had an input of the user in the last 2 minutes (today it is enough that the window is visible, `src/state/controller.ts`); on the phone when the app is in front and not locked.
- The draft in the composer, the selected room and the filters belong to each screen.
- A room that another screen deletes while it is open shows "This room was deleted." and goes back to the list.

These rules also apply to the desktop window alone, so issue 1.3 builds and tests them with no phone.

What issue 1.3 built (the contract for issues 2.1, 2.2 and 3.x):

- The argument is `expectedPreset: PermissionPreset`, required, on `edit_member` and `set_agent_defaults` (the name in the IPC call and in `src/core/commands.ts`; the Rust parameter is `expected_preset`). The phone snapshot (section 7.5) does not record the arguments of a command, so it does not show this argument; `tests/ipc.rs` tests it for both commands. The hub compares it with the stored preset of the member (`Member::launch_preset`, the preset that `get_member_settings` gives) in its actor task, the one writer of member rows, before each other check of the room state. The store compares it with the stored `permission_preset` of the agent defaults in the same `BEGIN IMMEDIATE` transaction as the write. A refusal is `HubError::Changed`, thus `ErrorKind::Conflict` with the text above; it writes nothing and sends no event. The kind and the text came with #500 (PR #516), so `error.rs` did not change.
- "Also for each role": a role default (`RoleDefault`) holds only the provider, the model and the effort, no preset. So nothing of a role is compared. When a role default gets a preset, its compare comes with it.
- The Edit dialog takes the preset of its form and the expected preset from `get_member_settings`, not from `MemberView.permissionPreset` (a view with no preset is "Edit in worktree" in the core). The dialog of the moderator sends the preset that it read, which the hub keeps (Ask). At each new `MemberView` of the agent while the dialog shows, and after a `conflict`, the dialog reads `get_member_settings` again and compares the values with its read (all the values, so a new prompt of the same length is a change). A view that comes while the first read runs is kept, and the compare runs when that read answers. A form with no change takes the new values; a form with a change shows the line.
- The UI: `src/state/dataSignals.ts` holds a count for each `DataPart`. The controller reads the parts of its state at `data://changed` (`agent_defaults`, `room_defaults` and `templates` always; `notifications` and `providers` only while the settings page shows) and adds 1 to the count of the part. At `core://resync` it adds 1 to each part and reads the templates and the defaults again. A component that reads a part itself (`repo_trust`, `approval_rules`, `worktrees`) reads it again at a new count while it shows (`useDataRevision`). The room header shows "Trust changed: it applies at the next start of each agent." also when such a read gives another trust than the header knew (a change of another screen). When the header knows no trust for a folder (its first read failed), the first good read has nothing to compare with: it shows the state with no "Trust changed" line.
- A form with a change keeps the values that it loaded. New values from the core replace a form with no change, and a form that has the same values. Else the form shows "This changed while this form was open." with "Use the new values" (`src/features/settings/ChangedLine.tsx`). The room settings send the brief only when the user changed it. For the guardrails they start from the current settings of the core and replace only the fields that the user changed from the loaded values, so a save does not write back a guardrail that another screen changed.
- A new form (the New room wizard, Add agent) follows the defaults field by field (decision of the coordinator in the review of PR #583, round 2):
  - A field that the user did not choose follows each new default by itself, as in `docs/design-m3.md`, section 12.
  - A field that the user chose, and each field of an agent of a template, never changes without an action of the user on that field.
  - The agent dialog of the wizard (Edit and Add agent) shows the value of the agent at its open and keeps it while it is open (review of PR #583, round 3). A field that the user changed in the dialog is chosen, also when a later change gave back the value at the open (#593), as in "Add agent" of the members panel. A new default that comes while the dialog is open changes no field of the dialog, so it is no change of the user. Each other field keeps its earlier state, and a field that nobody chose takes the current default at Done, also when the default changed while the dialog was open.
  - When the default preset changes after the form read its first defaults, the form shows "This changed while this form was open." with the button "OK", also when the user changed nothing. "OK" only closes the line: it changes no agent and no state "chosen". An agent with a chosen preset thus never starts to follow a later default. The next change of the default preset shows the line again.
  - The agent dialog of the wizard shows the same line with "OK" inside the dialog when the default preset changes while the dialog is open (#593); the line of the agents step is behind the dialog. The default at the open of the dialog is no change. "OK" in the dialog only closes the line of the dialog.
  - The first defaults that the form reads are no change, so they show no line. This holds also when the form first showed the built-in defaults because the first read of the defaults failed or was late: then a stored default of Full auto fills each preset that the user did not choose with no line. The Full auto badge of the agent, and in the wizard the Full auto warning above Start, still show. The controller reads the defaults at its start, so a form rarely opens before that read.
  - The Edit dialog of a member keeps "Use the new values": it loads the stored values of that one member, on the click of the user.
- `mark_room_read`: the default rule of the controller (`canSee`) is a visible window with the focus and an input of the user (`keydown`, `pointerdown`, `pointermove`, `wheel`, `touchstart`, and the `focus` event of the window, for a click from another app into the window) in the last 2 minutes (`PRESENCE_MS`). The phone app (issue 3.x) gives its own `canSee` (the app is in front and not locked), or it keeps the default, where a touch counts as an input.
- A room that another screen deletes while it shows sets `roomDeleted` in the state; `RoomDeletedNotice` shows "This room was deleted." and the state moves to the next room, as today. A delete of the same screen sets nothing. A choice of a room or a view, or OK, removes the notice. The narrow layout (issues 2.1 and 2.2) shows the room list at `roomDeleted`.

## 12. What the phone does with no connection

The phone shows the last state in memory with a line at the top: "No connection. Trying again…" or the sentence of the reason. Each action is off. The text of the composer stays.

Issue #632 builds "each action is off":

- The shell of the phone gives the state to the shared screens through `ActionsOffContext` (`src/features/actionsOff/actionsOff.tsx`). The desktop never gives it, so its controls render as before (a test compares the DOM). The state comes from the link of the phone Rust; the UI holds no source of truth.
- The state starts at once for a link that stopped (no try runs). For a link that tries again (`connecting`, `retrying`) it starts after 1.5 s (`ACTIONS_OFF_DELAY_MS`, `src/phone/shell/noConnection.ts`), so that a link that comes back in about a second does not make the buttons flicker. A tap in that short time gets the error of the client at once ("The phone is not connected to the computer."): the client never sends a change with no session. A risky call asks the user for a proof (the fingerprint or the PIN of the system) before it goes to the client. So the phone Rust refuses each call that needs a proof while the link has no session, before the prompt (`Phone::remote_call`, and also "Remove another phone" and "Turn off remote access"): in that short time, a create of a room with Full auto, the Save of "Defaults for new agents" with Full auto and the trust of a repository show the same sentence and no prompt of the system. The state ends at once when the link is connected again.
- One rule for each control. A control that sends a change is off. A control that only opens a form, a question or a sheet stays on; the control in it that sends the change is off and says why where it shows. A switch that writes in one of its two directions (Full auto, the trust of a repository, "Use my API key") is off.
- Off, with the visible sentence "Off while the phone has no connection to the computer." and the same sentence in `aria-describedby`: Send of the composer; in the wizard Start, "Turn on Full auto" of its confirm and "Start another room" of its question; each answer of an approval (Allow once, the key A, Deny in the reason form, each choice in the sheet of "Always allow", which shows the sentence too); Stop turn (the card and the view "Agents"); Retry (the error and the hold of a card); the confirm button of each inline question (Remove, Restart with handoff, Start fresh, Delete worktree, the delete of a rule); Compact in its dialog; the decisions of the gate (Deliver, the submit of Redirect and Dismiss); Continue; Accept and Keep open; Pause, Resume, Reopen and "Close the room" of the room header; Save of each form (the room settings, the agent dialog with Add agent, Edit and Replace moderator, "Save as template" and its Replace, the two groups of defaults); Delete of a room and of a template; the switches "Full auto", the trust of a repository with its question, "Use my API key" with its confirm, and the notifications.
- On: Back, the tabs, Settings, Cancel, Deny…, "Always allow…", Close, Redirect…, Dismiss…, Compact…, Restart…, Start fresh…, Remove…, Edit, the fields, "Read again" and "Try again" (reads), scrolling and reading. The text of the composer stays and stays editable.
- A send that was open when the link broke (issue #632, part 2): the client sends a change again after the reconnect, with the same request ID, for up to 5 minutes from its first send (`OPEN_CHANGE_LIFE`, section 6.4), and the computer does it at most once. On the phone the composer therefore does not stop at 30 s and offers no "Send again". After 30 s the page is free (Back works), the text can be edited, and Send stays off with the sentence "No answer yet. After a break of the connection, the phone sends the message again, and the computer posts it at most once. Send stays off until the computer answers. Back works: the send goes on, and if it fails, a notice names the room and the text comes back here." The forms already keep their button off after their 30 s (`usePageWrite`). The desktop keeps "Send again" after 30 s: its core is local and answers or fails.
- The send lives above the page of the room (`src/features/composer/heldSends.ts`, given by the phone layout of `App.tsx`), so Back does not end it. A composer of the room that mounts while the send runs shows its text, "Sending…" and Send off: the user cannot post it a second time from there. When the send ends while no composer of the room shows: a success leaves nothing; a failure gives a notice of the shell that names the room ('The message in "<room>" was not sent: <error> The text is back in the composer of the room.'), and the text comes back one time in the composer of that room, with the error, so that the user can look first and then send again; an outcome that can be in the room (`sent_while_locked`, `started_again`) gives a notice and no text. A lock unmounts the app, so it drops the held send and its text, as each other draft; the send itself goes on in the client. "Choose another computer" does the same, also when the user then goes Back to the same computer: the list of computers replaces the app, so the held send and its text go, and a later outcome gives no notice. That is the safe side: a held send never goes with the user to another computer, and no text of one computer shows on the screen of another.
- When the wait ends. The client ends an open change with the error "It is not known if this action was done. Look before you try again." 5 minutes after its first send when no session came back, and at once at a restart of the app at the computer (a new boot ID). On a live connection the client gives a change no time limit: the change waits for the answer of the computer. The UI adds no limit of its own, because the computer can still post the message, and a second send could post it twice. So "Sending…" can stay while the connection stays up and the computer does not answer. The user can leave with Back at any time, and the outcome comes back as above when it comes.

A change of the configuration that the manifest does not declare (for example the navigation mode or the font size) makes the Android activity again, and Tauri loads the page again: the open room, the draft and a held send go, as after an end of the app (issue #645; section 24).

After an end of the app, nothing is left to show, because the phone stores no content (R2). The screenshot of the app in the app switcher is hidden while the app lock is on. Issue 3.1 builds it in two parts. On Android the window gets the flag `FLAG_SECURE` while the app lock is on (`mobile/src-tauri/src/screen.rs`, through the JNI handle of Tauri, with no `unsafe`), and again at each return to the front, because Android can make the window of the activity again; Android then also allows no screenshot of the app. On each system the phone Rust sends `phone://cover` (`{ "cover": true }`) to the UI before anything else when the app goes to the background, and `{ "cover": false }` after the lock screen when it comes back; the UI shows a plain cover over each screen. A return that runs after a newer "going away" changes nothing (a counter), so a late "cover off" never comes after a newer "cover on", and the time away of before stays for the next return. iOS has no flag such as `FLAG_SECURE`, and a native cover view needs `unsafe` code (section 24).

## 13. The life of the desktop app

### 13.1 Close, tray, quit

| Remote access | Close of the window | Quit |
| --- | --- | --- |
| Off | Ends the app, as today | Ends the app |
| On | Hides the window. The core, the agents and the phones go on. The first time, a panel says so and names the way to quit | Ends the app: "Quit" of the tray asks first while agents work; `Cmd+Q`, the app menu and the Dock menu end it with no question, as today |

- While remote access is on, the app has a tray icon with "Open AI Chatrooms", the count of connected phones, and "Quit". When it turns off with a hidden window, the window opens again.
- "Quit" of the tray while agents work asks first, in a panel of the OS: "Agents work in 2 rooms. If you quit, their turns stop." `Cmd+Q`, the app menu, the Dock menu and a shutdown of the OS do not ask (orchestrator, review of PR #601, accepted for v0.2.0; the owner hears of it): macOS gives each of them the same exit event, and a question there would stop a log out of the user. It is the behaviour of the released app.
- macOS: a click on the icon in the Dock shows the window again.
- Linux: some desktops show no tray. A second start of the app shows the window of the first one (`FocusServer`, today). When the tray cannot be made, a close only minimizes the window. The packages need the library `libayatana-appindicator3`: check the dependency of the `.deb` and the content of the AppImage.
- A shutdown of the OS ends the app as today. `ends_core` stays the one place for the rule, with a test for each row of the table.
- The shutdown stops remote access first, in at most 500 ms, inside the 5 s of today.

Issue 0.2 built the hooks, each one a stub that keeps the behaviour of today. `state::start` reads `remote::settings` and, after the core is ready, starts `RemoteService::start(&core, settings, hold)` (issue 2.1 added `hold`) and puts it in the handle `RemoteAccess` (section 5.4). `Core::shutdown` stops it first with `remote::STOP_LIMIT` (500 ms). `Core::abort`, the test form of a kill, also stops it first: at a real kill the endpoint ends with the process. `launch` and `start_in` (the tests) start no remote access. `lib.rs` calls `background::on_setup(&App)`, `background::on_close(&Window) -> CloseAction` (`Close` or `Hide`) for a close request of the main window, and `background::on_run_event(&AppHandle, &RunEvent)` for each run event, before `ends_core`. The event of a click on the icon in the Dock (`RunEvent::Reopen`) exists only on macOS, and `tests/architecture.rs` permits no `cfg(target_os)` outside `process/platform.rs`: issue 2.3 gets the flag of that event from there and calls `background::on_reopen`. `on_run_event` runs for each event of the run loop: keep it cheap.

**Built by issue 2.3** (`src-tauri/src/background/`). Each part has a pure rule and a thin call to the OS behind a trait, with a fake in each test:

- **Live state, not claims.** The module follows the state of the service (`RemoteAccess::view`), never the claims of `RemoteSettings`. So a start with the mark "off" is `off`: the window shows.
- **Close.** `on_close` puts the window away itself and gives `Hide`; `lib.rs` only prevents the close. The close counts itself after the call of the OS, and the loop reads that count before its other facts: a moment of the loop whose facts were read before a close changes nothing, so a close at the same time as a moment never loses the way back (review of PR #601, P1-1). The window hides on macOS and Windows. It only minimizes on Linux in each case (the app cannot see if the desktop shows its tray), and on each system when the tray could not be made. The panel of the first close comes once for each data directory (the empty file `remote-close-told`).
- **The window comes back** when remote access is no longer `on` or `starting` (off, also from a phone; failed; a stop), from "Open" of the tray, and from the icon in the Dock (`platform::dock_reopen`). A read of the visibility of the window that fails counts as "not shown", so the module keeps its rule of the way back. When a step of the loop does not complete (a panic of a call of the OS), the module logs it at `error`, releases the sleep lock, shows the window, and a later close only minimizes.
- **The tray** shows while remote access is on or starts, and while the window is away by the app (so that a start with `--hidden` has a sign before remote access is known). Its menu: "Open AI Chatrooms", the count of connected phones, "Turn off remote access" and "Quit AI Chatrooms". "Turn off" runs in a task, and the tray shows the state from the next view of the core, never from the click. Its effects come at once (section 9.4); the tray waits for its answer at most `TURN_OFF_ANSWER_LIMIT` (10 s), then takes a new click, and the change runs on in its own task. "Quit" calls `RemoteAccess::stop`, which never waits for the lock of the changes and ends in at most `remote::STOP_LIMIT`. On Linux the app asks `platform::tray_library_loads` before it makes the tray, because the library panics when `libayatana-appindicator3` does not load.
- **Quit.** Only "Quit" of the tray asks first (the table above). The question counts the rooms where a member works, by the rule of the hold of the updater (`hub/hold.rs`, which the hub keeps private: a test reads both rules and fails when they differ), from the store, in at most 2 s; a failed read and a read that takes longer also ask. After "Quit" the module acts no more (no window, no change of the login item, the sleep lock goes), calls `RemoteAccess::stop` and then the exit, whose `Core::shutdown` calls the stop again. While the updater installs, "Quit" only asks for the exit, which the updater holds.
- **`--hidden`.** The main window starts hidden (`tauri.conf.json`), and `background::start_window`, which `on_setup` calls, shows it unless the start has `--hidden` (on Linux it shows minimized). A test reads `tauri.conf.json` and the source of `on_setup` and fails when the configuration hides the window without that call. The window then stays away while the core starts and while remote access starts or is on. It shows when the core fails, when remote access is `off` or `failed` (the key store, the endpoint, the mark), when the place of the service closes, and after 60 s with no state of remote access. A second start with `--hidden` still shows the window of the first copy, as each second start does (13.2: the argument does nothing else). The restart of the updater keeps the arguments of the first start, so a copy that started at login starts again with `--hidden`; `state::start` then shows the window at the first start after an install (`UpdateAtStart::focus_window`, `focus_main_window`), and the module keeps a window that another part showed.
- **Start at login.** Changed by issue #624: this module does not touch the login item. The service of remote access reads and writes it (`remote/login.rs`, section 13.2). A debug build uses the name "AI Chatrooms (dev)", so it never changes the login item of the release build. Each call runs on a thread of its own (`autostart::LoginWorker`): a caller waits at most `autostart::LIMIT` (2 s), and a later answer of a write is only logged. For "there" the write puts the entry each time, so that the entry names this program.
- **The pairing when the window goes away (issue #599).** The settings page stays mounted while the window is away, so a pairing code that shows would stay live with nobody to see it. A close that puts the window away (hide or minimize) ends the live pairing (`AppParts::cancel_pairing`), as "Cancel" of the page does.
- **What the page shows (issue #624).** The page shows what the OS says (section 13.2). Before issue #624 it showed the value of the checked file, and the module wrote that value to the OS at the first `on` of each start, so an entry that the user removed in the OS came back.
- **Stay awake.** The lock follows the state `on` and the setting; "While agents work" reads the store each 15 s while it applies. One thread owns the lock: `keepawake` 0.6.1 with `display(false)`, `idle(true)` and `sleep(false)` on each system (13.3). Each lock ends with the process.

### 13.2 Start at login

Off by default. The switch shows while remote access is on, and it turns off with it. The app then starts with the argument `--hidden` and shows no window. The argument does nothing else: with remote access off, the window shows. When the start of the core or of remote access fails, the window shows too. Use `tauri-plugin-autostart`, with its calls from Rust only. For an AppImage the entry must name the AppImage file, not the mounted program.

**The OS is the record (issue #624).** The page shows what the OS says, not what the app wrote. `get_remote_access` reads the login item before it answers, and the service reads it again after each change. The page reads `get_remote_access` again at each `remote://changed`, so one event gives one read of the OS; the view in the payload of the event carries the last answer of the OS, and the shell (`useRemoteState`) takes only the state from it. When the OS says another value than the settings of the app, the settings follow the OS: from "on" to "off" (the user removed the entry) and from "off" to "on". The settings in memory change at once, and the file at its next write. No rule acts on the value of the file: it only fills the switch when the OS does not answer.

**What "the OS says" means on each system.** It is what `tauri-plugin-autostart` 2.7.0 (`auto-launch` 0.6.1) reads. On Windows: the value in the `Run` key and its state in `StartupApproved\Run`, so an entry that the user disabled in Task Manager or in Settings reads as off. On macOS: only that the launch agent file `~/Library/LaunchAgents/<name>.plist` exists. The switch "Allow in the Background" of System Settings (macOS 13 and later) turns a launch agent off and keeps its file, so the page still shows such an item as on. On Linux: only that the file in `~/.config/autostart` exists; a desktop that turns an entry off with a key in the file is not seen. So on macOS and Linux the page follows only a removal of the file. A later issue reads the real state (#631, see section 24).

**Only a change of the user writes.** The app writes the login item only for a change of the user: the switch at the computer, and each "Turn off" and "Reset", from the computer or from a phone, which remove the item because the switch turns off with remote access. The removal is best effort: remote access goes off at once, and neither the page nor a phone waits for the OS or depends on its answer (the write has the time limit `autostart::LIMIT`, 2 s). A removal that fails or gets no answer leaves the item, and the page then shows the switch on while off (below). A refused "Turn off" of a phone (a confirmation that is not valid) writes nothing. A start of the app, a "Turn on", a change of another setting, an update and a read write nothing. So the app never adds again an item that the user removed. A phone does not see the login item: `get_remote_access`, `set_remote_access` and `remote://changed` are desktop only (section 5). When a "Turn off" comes while the switch writes "on" (a "Turn off" does not wait for the lock of the changes, section 9.4), the switch writes "off" again after its write, so the item never stays on. When the OS refuses a write, the switch answers "Your computer did not change the login item. Try again." and the settings do not change. When the OS does not answer in time, the switch answers "Your computer did not answer in time. The change can still happen. The switch shows what your computer says the next time that the page reads it." When the OS took the change and only `remote.json` was not written, the answer is success: the OS is the record, and the page shows it.

**An OS that does not answer.** `start_at_login_unknown` is then `true`. The page says "Your computer did not say if the app starts at login. The switch shows the last state that the app knows.", the switch shows the settings of the app, and it still works. Nothing is written for it.

**While remote access is off.** The switch also shows when the OS still has the item (the removal at a "Turn off" or a "Reset" failed or got no answer), with the text "Remote access is off, but the app still starts at login. Turn the switch off to stop it." Only "off" works then: "on" gives `conflict`.

### 13.3 Stay awake

The setting "Keep the computer awake" has three values: "While agents work" (default), "While remote access is on", "Never". It has an effect only while remote access is on. It uses the crate `keepawake` and stops only the sleep of an idle computer, never that of the screen, and never a sleep that the user asks for (the menu, the power button, a closed lid). Issue 2.3 reads `keepawake` 0.6.1: `idle` is the IOKit assertion `PreventUserIdleSystemSleep` on macOS, `ES_SYSTEM_REQUIRED` on Windows and a logind lock `idle` (mode `block`) on Linux; `sleep` is `PreventSystemSleep`, `ES_AWAYMODE_REQUIRED` and a logind lock `sleep` (mode `block`), which on Linux also holds a suspend from the menu. So the app takes `idle` only, on each system. `display` (the screen) stays off. The page says that a laptop still sleeps when it is closed, and that a computer that sleeps cannot be reached. "Agents work" means that at least one member is in a turn, with 2 minutes after the last one.

## 14. The narrow layout

### 14.1 Rules

- The phone build sets `<html data-form="phone">`. Each rule of the narrow layout starts with this attribute, never with a width. So a change for the phone cannot change the desktop layout, and a phone on its side does not change to the desktop layout.
- No hover. Each text that is today only in a `title` needs a form for a tap. These are the known ones: the turns of the moderator, the two texts of the trust state, the Full auto warning badge, the full path of a folder, the signs at the room switch, and the count of approvals in the sidebar.
- A target for a finger is at least 44 px. Text fields have a font of at least 16 px, or iOS zooms in.
- The page respects the safe areas and the keyboard: the composer stays above the keyboard. `env(safe-area-inset-*)` is 0 until `index.html` has `viewport-fit=cover` in its `viewport` tag. Issue 3.2 (#528), the first issue that needs the safe areas, adds it; `src/phone/phone.phone.css` (issue 0.3) already uses the insets. Android: the project of Tauri 2 starts the activity edge to edge (`enableEdgeToEdge()` in the generated `MainActivity`; its target SDK 37 makes it the rule from Android 15), wry 0.58 and Tauri 2.13 do nothing with the insets, and older System WebView versions give 0 for `env(safe-area-inset-*)`. The first emulator run of PR #612 (API 34) showed the page under the status bar. So a small local plugin, `mobile/plugins/insets` (a Kotlin class and no command, so the webview can call nothing of it), puts a listener of the insets (`OnApplyWindowInsetsListener`) on the parent of the webview (`android.R.id.content`). At each change it sets the insets of the system bars, the display cutout and the keyboard (`systemBars | displayCutout`, and the larger of that bottom and the `ime` bottom) as the padding of that view, and consumes them. The webview then has only the safe part of the screen, and the bars and the keyboard show the background of the window. Tauri loads a plugin one time, but Android can make the activity again (for example after a change of the navigation bar), so the plugin sets the listener again at each `onResume`, on the activity of now. JNI alone cannot make a listener (it needs a Java or Kotlin class), so the first form, a padding from the phone Rust through JNI at some window events, could not follow the keyboard, and it kept an old padding after a turn with the 3-button bar (run 52896451778 of `mobile.yml`). One path on each system (review of PR #635, P2-3): on Android the native padding owns the insets, and the CSS adds none. The boot of the phone sets `data-insets="native"` on the root element before the first paint when the user agent names Android (`src/phone/insets.ts`; the System WebView names Android, and the app sets no user agent of its own; the phone Rust knows the system for certain, but the page gets no value from it before the first paint, and `PhoneView` has no field for it, so a check against it would need a change of the view), and the phone CSS then sets `--phone-inset-*` to 0; elsewhere these variables are `env(safe-area-inset-*)`, and each rule of the phone CSS uses the variables only. So a System WebView that fills `env()` gives no second space. iOS and a browser keep the CSS path. With the keyboard open the page is lower by the height of the keyboard, so upright it is often under 520 px high (also on a common phone 360 px wide) and the rules of a phone on its side apply (section 14.2). On a low, narrow screen (520 px high or less and 480 px wide or less: upright with the keyboard, or an upright split screen) the line of the room that stays in view has no place for the count of the open requests: the count goes to the bar of all rooms over the room, the name stays on one line, and the view takes its height from the slot of the room (a size container), so the line covers nothing. While the text field of the composer has the focus, the facts row, the switch and the signs of Chat also go away, so the view fills the slot and Send is in view (Enter adds a line on a phone, so only Send sends; review of PR #635, verify round 3, P2-1). The Filters row of the messages also goes away while no filter is on (verify round 4, P3-1: about 50 px more for the messages); "Filters: on" stays, because it tells that messages are hidden. They come back when the field loses the focus. A WebView older than Chromium 105 has no `:has()` and no container units, and keeps the layout of a low screen. A headless Chrome check measured Send in view at 320 x 357, 360 x 496 and 360 x 468 CSS px, and no change at 384 x 522 and wider. The Android runs of `mobile.yml` check it on API 34 and 35 (`mobile/scripts/android-screen-checks.sh`, section 24). The plugin also gives the content view the background colour of the page (`--color-bg`) and the icon contrast of the bars for the light or the dark mode, at each return to the front and at each change of the mode (the manifest has `uiMode` in `configChanges`, so a change of the mode does not make the activity again).
- The back gesture of Android closes the top dialog, then the room, then the app. One stack in `src/phone/` has the order.
- The rules of the back stack (`src/phone/nav.ts`; `useBackLayer`, `usePageBusy` and `Modal` in `src/features/roomSettings/Modal.tsx`; issue 3.2). Each page and each dialog is one layer. Each `onClose` of a layer must really close it: the stack removed the layer already, so a layer that stays open has no layer, and the next gesture closes the layer under it. A dialog with a write in flight refuses to close: it sets `busy`. A component in a page calls `usePageBusy(busy, reason)` while its write runs. Back never traps the user: each busy page has a time limit or leaves. A write with a time limit (a send of the composer, 30 s) keeps its page, and the shell shows the reason (for example "Sending the message. Back works when it ends.") after each refused Back. A write with no time limit (an answer to an approval request, section 7.4) does not keep its page: Back leaves at once, and the page stays mounted, not visible, until the write ends. So its state stays, and the user cannot send a second answer. A failure that comes while the page does not show goes to a notice of the shell ("The answer was not sent: …"), on the page that shows then. The layer of a page comes before the content of the page in the tree (a sibling before it, not a parent), because React runs the effects of a child before the effects of its parent. A page under another page stays mounted, `inert` and not visible, so that its draft, its view and its scroll place stay. After Back, the focus goes to the control that opened the page, else to the heading of the page that shows. On a phone on its side, a page scrolls in its own slot, never the shell, so a hidden page adds no height. `inert` needs iOS 15.5 or Android System WebView 102 (Chromium 102); on an older version, `visibility: hidden` still keeps the hidden page out of the focus order and of the screen reader, and `pointer-events: none` keeps the taps out.
- The forms of issue 3.3 (`usePageWrite` in `src/features/roomSettings/pageWrite.ts`; review of PR #608). Each write of a form has the time limit of the composer (30 s): the page and its dialog refuse Back with the reason, then Back works and the form says that the outcome is not known. The fields and the submit stay locked, but each visible Cancel works again and closes its sheet or its question, because iOS has no back gesture. A failure that comes after the form went goes to one notice of the shell for each item, with its name ("The settings of the room X were not saved: …"). The key of a notice is unique for each item (for example the member ID for the Edit dialog of an agent). The notice goes with its own OK, with its own Open (an item of a room), at a new write of the same item and when its room goes. A room that opens from the list does not take away a failure notice of that room. A failure while the form still shows stays in the form. The notices of the shell are in one box with a height limit (40 % of the screen) and its own scroll, so that many notices never cover the page; the reason of a refused Back is outside that box. A write that ends after the user left its form changes only that form: it never closes, replaces or fills another form, page or dialog, and it never moves the focus (`gone` and `leave` of `usePageWrite`). So a late save of a dialog does not close the dialog that the user opened after Cancel. A create of a room shows the new room only when the wizard that sent it is still its page. Else the view stays, and a notice says "The room X was made.", with Open; that notice also goes when the room opens from the list. With no room before it, the new room becomes the active room in the list, and the view stays (also Settings and an open settings group). While a create waits, a new wizard says that the app waits for the computer to make the earlier room, and its Start asks "A room is still being made. Start another room anyway?" before it sends a second create. The computer can never answer, so Start is never off for this reason.
- No inline style. The strict policy of the bundle applies.
- Long code and tables scroll inside their own box. The page itself never scrolls to the side.

### 14.2 Each screen

| Screen | On the phone |
| --- | --- |
| Sidebar | The first page: the list of rooms, with New room, Templates, Settings, and the approvals of all rooms as a bar at the top |
| Room | A full page with a back button, the name, the state, and "Full auto" when the switch of #500 is on (section 16.3). The room actions go into a menu |
| Switch Chat, Agents | Stays under the header. Members becomes a third button, because the right column has no place |
| Timeline | Full width. The filters open as a sheet. The banners of the gate stay |
| Composer | At the bottom, up to 6 lines, then it scrolls. The recipients and "urgent" open as a sheet. Enter makes a new line; only the button sends |
| View "Agents" | The select for the agent at the top, 5 turns for each page, a tap for a whole result (section 6.5) |
| Members panel | A list. A tap opens the card of the agent as a page, with its actions |
| Agent form, moderator form, existing session | One column. The help texts are open, not on hover |
| Wizard | One step for each page, "Back" and "Next" at the bottom, the folder browser (section 15) |
| Approvals tray | A page. The whole input is there to read before the buttons. "Always allow" opens a sheet with the choices of the core (section 16.2). The row and the sheet show the note of the core about the request (`approval.note`, for example that Allow once is wide on a CLI with no sandbox for a command; PRD 12). The UI has no text of a provider |
| Room settings, guardrails | One column |
| Settings | A list of the groups, then one page for each. Actions that work only at the computer do not show |
| Templates | A list with a menu for each one |
| Dialogs | A sheet from the bottom, with the same buttons and the same focus rules |

## 15. The folder browser

The wizard on the desktop has a text field for the path. On a phone nobody types such a path. The new command:

```rust
pub struct FolderQuery { pub path: Option<String> } // none: the list of roots
pub struct FolderPage {
    pub path: Option<String>,
    pub parent: Option<String>,
    pub folders: Vec<FolderItem>,     // name, path, is_git_repo
    pub more: bool,                   // more than 500 folders
    pub is_git_repo: Option<bool>,    // the folder of the page; none on the list of roots (absent in JSON)
}
```

- The roots are the home folder (only when the environment names one) and the folders of the rooms that exist. A path outside of them is `invalid`. The core resolves the real path first, so a link does not lead out of a root.
- The check of a query (issue 3.3, review of PR #608):
  1. By its text, before any call of the file system: an absolute path; on Windows no network path (`\\host\share`), no verbatim or device path (`\\?\`, `\\.\`, `\??\`) and no component with a device name (`CON`, `NUL`, `COM1`, ...), a dot or a space at the end, or a `:` after the drive, also under a root; then, with `.` and `..` removed by text, under a root (as the room has it, or its real path) with no name that starts with a dot between the root and the folder. The compare is by components and by the exact text, so on Windows and macOS a path with another case of a letter is refused; the browser sends only the paths of its pages.
  2. Its real path: inside a real root, with no part between the root and the folder that the system hides (a name with a dot, the hidden flag of macOS, the hidden attribute of Windows; the system attribute alone does not hide a folder, as in Explorer). When the real path cannot be resolved, the nearest entry above that exists decides: inside a root, the error of the read; inside a hidden folder (through a link of the user), `invalid` with the sentence of a hidden folder; outside of each root, or a broken link, `invalid`. So each path outside of the roots, and each path inside a hidden folder, gets the same answer, whether it exists, is a file or cannot be read.
  3. After the read, the real path again: a folder that changed into a link during the read gives "the folder changed during the read; try again".
- It gives folders only: no files, no hidden folders, no sizes, no content. A folder that is a link shows only when its real path passes step 2, and on Windows only when its target is no network or device path. What the browser does not show, it does not open: a hidden folder and a folder inside one are `invalid` ("the folder is hidden or inside a hidden folder"), but for a room folder inside a hidden folder, which is a root. The text field of the wizard (`inspect_repo`) has no such rule.
- At most 500 entries, sorted by name. The read of a page runs in a blocking task with a limit of 5 s, and at most 2 of them run at the same time. A call with no free place gets "the computer still reads other folders that do not answer" at once. A network folder that does not answer gives a sentence. At most one read for each folder (the query path, by its text after `.` and `..` are removed) runs at a time: a second call for a folder whose read still runs waits for the same read, with its own limit of 5 s, and takes no place (verify round 2 of PR #608). So one folder that does not answer (macOS asks at the computer and nobody is there, or a network folder) keeps one place only, and the user can choose another folder. The comparison is by text: another spelling of the same folder (other capital letters on a system that ignores them, or a path through a link) starts a second read, and the limit of two places still holds. Two different folders that do not answer still take both places until their system calls return; a hard network mount can keep them until the app starts again. Issue 0.2 gave `list_folders` as a stub. Issue 3.3 builds each rule of this list, with a test for each one.
- The roots are resolved apart from the read of a page: each root in its own blocking task, with a limit of 2 s for all of them together, and at most one task for each root at a time (a second call waits for the same task). The list of the roots takes no place of a page read. A root that does not answer in the limit is left out of that answer: the list of the roots does not show it, and a folder inside it gives "the folder of this room did not answer in 2 s" with no read. A later call does not wait for a root whose task runs for longer than the limit already. When the task ends, the root shows again.
- The mark "Git repository": each root, the folder of the page (`FolderPage.isGitRepo`, absent on the list of the roots) and each folder of the page, but for the page of the home folder. On the page of the home folder the core looks into no folder of the page, because macOS asks at the computer for Desktop, Documents and Downloads when the app looks into them. The phone then shows those folders with no mark. When the user opens one, the page shows its mark, and "Use this folder" goes through `inspect_repo` as today.
- macOS can ask at the computer for the access to Documents, Desktop or Downloads when the user opens one of them. The phone then says "The computer asks for permission. Answer there, or choose another folder.".
- The user can still type a path. `inspect_repo` checks the choice as today.

The limits protect the user from a long or a confusing list. They are not a security boundary: a paired phone can create an agent, and an agent can read files. The desktop wizard can use the same browser later; the first version adds it only to the phone.

## 16. Risky actions on the phone

### 16.1 The second question

The phone asks for Face ID, fingerprint or the PIN of the phone before it sends these, each time:

- a new or changed agent with the preset Full auto, also as a default,
- the switch "Full auto for every agent" when it goes on, also in a new room (section 16.3),
- "Always allow", with the exact words of the rule (section 16.2),
- trust for a repository,
- "Use my API key",
- the delete of a room or of a worktree,
- "Remove another phone" and "Turn off remote access" (section 8.4).

**The phone Rust, not the webview, asks.** The webview renders agent text, so it never writes the text of the question:

- The phone Rust reads the rule from the surface table and computes from the arguments if the call is risky.
- It writes the text of the prompt of the OS from the call: the action, the room name and the agent name. For "Always allow" it reads the approval and the choice from the core by their IDs, and shows the words of the core.
- After the proof, it makes the `Confirmation`: the request ID, the command and the hash of the arguments (section 7.2).
- The webview of the phone gets no permission of the biometric plugin and of the notification plugin. Only the phone Rust calls them.

**What the core checks.** The core computes the rule itself from the arguments. A risky call must carry a confirmation with its own request ID, its own command and the hash of its own arguments. A confirmation for one action thus cannot be used for another, and a call that the webview changed after the proof fails. For `answer_approval`, the core also takes only a choice that it offered (section 16.2).

The limit: the biometric plugin gives only success or failure. So the proof is as good as the phone app that asks. It protects a phone that somebody else holds while it is open. It does not protect against a changed phone app: a paired phone has the rights of the user. A later version can use a key on the phone that needs the proof of the user for each use, and the core can then check a signature (section 24, "open"). A phone with no lock at all cannot do these actions, and the sentence tells why.

**App lock.** On by default: after 5 minutes in the background the app asks for the same proof. While it is locked, the Rust of the phone refuses each command and sends no content to the webview. The user can turn it off in "This phone", and this also needs the proof.

Issue 3.1 adds these rules, so that no answer of the OS leaves the app with no way out, and each one fails closed:

- The status of the phone ("has a screen lock?") decides only at the start of the app: a phone with no lock at all does not lock at the start. After the start the status decides nothing, because it can be stale: the iOS plugin reads it once, when it loads (tauri-plugin-biometric 2.5.0, `ios/Sources/BiometricPlugin.swift`, `load` at lines 50 to 81, and `status` at lines 84 to 97 gives the stored value). The status is then only a hint for the text of the UI. On Android the status of the plugin never says "no lock" (it asks only for a fingerprint), so the phone first asks Android itself (`KeyguardManager.isDeviceSecure()`, through the JNI handle of Tauri, `mobile/src-tauri/src/screen.rs`): it is true for a PIN-only phone too. Where the two differ, "a lock is set" wins. When Android gives no answer, the status of the plugin applies, and a status that is not "no lock" locks.
- The prompt decides, because it asks the OS fresh each time. On iOS, `authenticate` (line 100) makes a new `LAContext` for each call (line 114) and evaluates `.deviceOwnerAuthentication` (lines 127 to 129); the phone always sets `allowDeviceCredential`, so the guard at line 105 passes also when the stored status says "not available". With no passcode, iOS answers `LAError.passcodeNotSet` at once, which the plugin gives as `passcodeNotSet` (line 39). On Android each prompt reads `KeyguardManager.isDeviceSecure()` again (`BiometricActivity.kt`, lines 150 to 165) and finishes with `ERROR_NO_DEVICE_CREDENTIAL`, which the plugin gives as `passcodeNotSet` (`BiometricPlugin.kt`, line 86).
- So, after the start: when the app lock is on and the time away passed, the app locks, on each phone. The unlock shows the prompt. Its answer "no screen lock" unlocks at that moment, as `vibe-code` does (to remove the screen lock a person must know it), so a phone with no lock unlocks with one tap. Each risky action and "lock off" always show the prompt, and only its fresh answer "no screen lock" refuses them, with the sentence "This phone has no screen lock, so the app cannot ask for your confirmation. Set a PIN or a screen lock on the phone first." So on a phone with no screen lock the answer "no screen lock" opens the app lock, but refuses each risky action and "lock off". The phone never keeps an answer for a later decision. So a phone that gets a screen lock later locks after the time away and asks for the proof at each risky action, on iOS and on Android, also when the status still says "no lock".
- The prompt of the app itself takes the app out of the front (on iOS a "going away" comes, and possibly no return after the system sheet). After the proof in that prompt, the phone ends that time away, so that the time of the prompt never counts. After an answer with no proof the time stays (the app can lock early: it fails closed).
- "Start again on this phone" works also while the app is locked (a prompt that never shows, a key store that lost its key). It gives nothing of the computer: it removes the key, the list and the settings of the phone. Before the unlock it drops each pending answer, stops the connection, loads the page of the webview again (so no state of the computer from before stays on the screen) and removes the notifications that the OS shows (they can hold names). Only then the app unlocks. When the key does not go (for example a key store of iOS that does not open), it removes nothing else, stays locked and says so. When the key goes but a file of the phone does not, the app stays locked and says so, and a second "Start again" completes the step (a key or a file that is not there is no error). The UI also drops each state of the computer at `phone://locked` (issue 4.1).
- "Start again" changes a counter (the epoch) first. Each task that waits (a pairing that waits for the computer, a connection, a change that waits for its answer, a removal, the lock setting) checks the epoch under the same lock before it writes the list or the settings, opens a connection, shows a notification or gives its result, and drops its work when "Start again" ran. Its answer then says so: "Start again on this phone ran while this waited, so the phone dropped it. A change may have been done at the computer." (kind `started_again`). A pairing writes its computer first into its own folder (`pairing/` of the data folder), and the phone moves it into the list only when no "Start again" ran. "Start again" also stops a pairing that waits for the computer, and waits up to 2 s for its end, before it removes the key. In that time the phone sends the UI no event, so the UI shows that it is busy (issue 4.1). "Back" stops such a pairing in the same way: its computer never goes into the list, also when the computer allows after "Back", and the answer of the pairing says "You stopped the pairing, so this phone did not save the computer. If the computer lists this phone, remove it there." (kind `pairing_stopped`).

### 16.2 "Always allow" (#499)

Owner decision of 29 December 2026: a rule is the first word or the first two words of a command, and the app has no list of dangerous commands. The phone has no rule engine. The core decides everything:

- The core splits the line, finds the choices and puts them into the approval: for example each `git commit` command (the proposal), each `git` command, or only this exact command. Each choice has an ID and its words. #499 owns the type. This design needs one thing from it: **the choices are data of the approval, made by the core, and not made in the UI.** `docs/design-always-allow.md` (sections 6 and 8) gives the types: `ApprovalView.choices` (a list of `RuleChoice`), `ApprovalView.unsandboxed`, and the answer `always_allow` with the `choice` ID.
- The phone shows the same choices in the same order, with the same words and the same proposal as the tray of the desktop, because both use the same component. For Codex, it also shows the sentence that an allowed command runs with no sandbox.
- The phone sends the ID of the choice, never the text of a rule. The core takes only a choice that it offered for this approval, and makes the rule from its own data.
- When the core offers no wide choice (for example a line that it cannot split), the phone shows only what the approval has.
- After the tap, the prompt of the OS shows the words of the rule and the name of the agent. The phone Rust writes it from the data of the core (section 16.1). This is so for each prefix choice. The exact choice has no words (`RuleChoice.starts` is empty): its rule matches the key that the driver makes from the whole input of the request (`docs/design-m3.md`, section 7.2), and the phone has no rule engine to show what that key covers. So the phone refuses the exact choice with the sentence "The phone cannot show what this action does, so it does not send it. Do it at the computer." (review round 3 of PR #609).
- For a chain or a pipe, the core decides which rules it needs and if the line asks. The phone shows the whole line.
- The phone shows the rules of an agent and can remove each one, with no second question.

### 16.3 The switch "Full auto for every agent" (#500)

Owner decision of 29 December 2026: one switch puts each agent of a room on Full auto, also an agent that the user adds later. The user confirms one time. Off gives each agent its earlier preset. The moderator does not change.

**The phone has the switch**, in the room settings and in the wizard, as the desktop. When the user turns it on:

1. The phone shows the same text as the desktop: the names of the agents, and what Full auto means.
2. It asks for Face ID, fingerprint or PIN, also when the user confirmed on the desktop at an earlier time.
3. The core does the change. The rules for a running turn and for a waiting approval are those of #500; the phone only follows the events.

Off needs no proof: it takes a right away.

**How the phone shows it.** The words "Full auto", not only a colour or a sign:

- in the list of rooms, next to the name of the room,
- in the header of the room, on Chat, Agents and Members. A tap opens the text, the names of the agents and "Turn off",
- on the card of each agent, with the warning badge of today,
- in the form for a new agent: "This room is on Full auto. The new agent also runs on Full auto."

An agent that the user adds from the phone to such a room needs no proof of its own, when its form does not set Full auto itself. The owner wants one confirmation for the switch. A proof here would also protect nothing: a person with the open phone can already write to the agents that run on Full auto.

**What this design needs from #500:**

- The arguments of the command show by themselves that the switch goes on. So use a command of its own, or a field that the UI sends only when the switch changes. Else each other change of the room settings would ask for a proof.
- The command carries the state of the switch that the form loaded, and the core refuses it with `conflict` when the stored state differs (section 11.2). So a stale form cannot turn Full auto on again.
- `RoomSummary` says that the switch is on, so that `room://changed` brings it to the list of rooms and to the second screen.
- No bus tool can change it, also not one of the moderator.
- A template can hold the switch. The proof comes at `create_room`, not at the save of the template.

## 17. Notifications on the phone

- The computer decides about a notice with the rules of `notify/` that exist (approval needed, agent error, guardrail, API key in use, room quiet), and sends the frame `Notice` to each connected phone. The rule "no notice while the main window is in front" applies only to the computer. So the rules exist one time. Issue 0.2 built the hook: `notify::PhoneNotices` (`fn notice(&self, notice: &PhoneNotice)`; it must not wait and must not panic), set with `Notices::set_phone_notices(Option<Arc<dyn PhoneNotices>>)`. `PhoneNotice { room, kind, count, text, room_name, member_name }` holds the text of the desktop notice, and (issue 2.1) the names that the frame `Notice` carries: the room name and the name of the one agent of the text, when it names one. While the phones are set, the notifier keeps a second merge window for them. At its end it applies each rule of the desktop: the merge (one notice with its count), "still true", the limit of notices in each window and the switches of the user (also "quiet"); a room or a member that is gone gives no notice. Only the rule about the main window in front and the permission of the OS do not apply to a phone. Then it calls the hook. One function applies these rules for the desktop and for the phones, so the tests of the desktop rules also cover the phones; `tests/notify.rs` has a test of the limit for the phones.

Issue 2.1 sets the hook from `state.rs`, which it owns (the first way): `state::start` calls `core.notices().set_phone_notices(..)` with a hook that holds the service only weakly and calls `RemoteService::phone_notice`. `src/remote/` never gets the `Notices` object itself, also not as an argument of `RemoteService::start`. Rule 7 of `tests/architecture.rs` refuses `Core::notices()` in `src/remote/` (section 4.2), because `Notices` can also show a desktop notice.

The switches of the computer (`NotificationSettings`, also "quiet") also apply to the phones. So the switch of the phone for each kind (issues 2.1 and 4.x) can only narrow what the computer allows: a phone never gets a kind that the computer turned off. The settings page of the phone says so.
- A notice holds the same text as on the desktop: the room name and the kind, and for some kinds the name of one agent, a count or the names of guardrails. Never a message body, a tool input or a path.
- **On the lock screen.** By default the phone shows only the kind, for example "An approval waits", with no room and no agent name, because other people can see a locked phone. The switch "Show room and agent names" in "This phone" is off by default.
- The phone Rust shows the notices. The webview has no notification permission.
- The phone has its own switch for each kind, with the defaults of the desktop. It shows no notice for the room that is open in front.
- **The limit, which the app says in plain words:** "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too." There is no push server: it needs a server of this project and, for iPhone, a paid account. A permanent service on Android is a later issue.

## 18. The relays and their terms

What the current vendor pages say (29 December 2026, section 26):

- The free public relays of the company behind `iroh` are for "development and hobby use only". They have a speed limit with no published number, no promise of service, and no separate terms. The page also says: "We recommend against using public relays for sensitive or confidential data." The content of our connections is encrypted from end to end, so the relay cannot read it. But the relay sees the IP addresses, the times and the amounts of data (section 19.2). Only the newest stable release of `iroh` has official support, and the company "reserves the right to remove support for older iroh versions at any time".
- The general terms of the company allow lawful use, "as is", with no promise of an uninterrupted service.
- A paid shared relay costs 19 USD each month (100 GB, then 0.09 USD for each GB) and needs an API key. The pages do not say if such a key may be in a public app. A dedicated relay costs 199 USD more each month for each region.
- The relay program is open source, so a user can run their own.

The design (owner decision 2):

- `v0.2.0` uses the free public relays, and the page, the README and the site pages say that this part is a preview with no promise.
- The setting "Own relay" takes one `https` URL. The QR code gives it to the phone. After a change of it, a paired phone still finds the new relay through the lookup. The first version has no access token for a relay.
- The state `Failed` or "No relay" is visible at the computer. Phones on the same network can go on with their direct connection.
- Keep `iroh` new: check its version for each release. A phone app that the user does not update can stop to work when the company ends the support of its version. The site page "Remote access" says so.

## 19. Threat model

### 19.1 What we protect

The control of the agents, which run with the rights of the user. The content of the rooms and the transcripts. The keys.

### 19.2 Who is trusted, and with what

| Party | What it can do | What stops more |
| --- | --- | --- |
| The user at the computer | All | |
| A paired phone | All that section 5 allows. In effect it has the rights of the user of the computer, because it can create an agent on Full auto | The app lock, the second question (section 16), "Remove" at the computer or from another paired phone |
| A person with a lost phone | The same, after the lock of the phone and the lock of the app. A user with no second phone cannot stop it until they are at the computer | Remove the phone at the computer, or from a second paired phone (section 8.4) |
| A person who sees the QR code | One try to pair, for 5 minutes. In the pairing window (section 8.1, step 4), it can derive the pairing key, pass the filter and so learn the IP addresses of the computer. After the pairing window, it is in the row "A device on the internet that knows the public key" (section 8.5) | The panel at the computer with the six digits. An unexpected question gets "Do not allow" |
| A relay, or the lookup service | It sees the public keys, the IP addresses, the times and the amounts of data, and the protocol name, so also that this is AI Chatrooms. It can stop the connection. A relay in the relay map of the computer that does not follow the protocol can put the endpoint ID of a paired phone on the packets of another device. That device then passes the filter and learns all direct addresses of the computer, also the LAN and IPv6 ones, at any time while remote access is on (section 8.5, point 6) | The content is encrypted from end to end. It cannot read or change it, or act as the phone: each connection is allowed only by the key that the handshake proved (section 8.5) |
| A device on the internet that knows the public key | Nothing in the app. Through an honest relay, it gets no answer. When it can reach a direct address of the computer, it can learn the other addresses, and it can use up the tries of a minute (section 8.5) | The filter, the pairing key and the counts (section 8.5) |
| An agent | It has no path in the app: not to a pairing, not to remote access, not to the switch of #500. Each command that it runs with no sandbox is a program of the row below (section 9.6) | macOS: the questions of the OS. Windows and Linux: only the signals of section 9.7 |
| Another program of the same OS user | On Windows and Linux: turn on remote access and let in a device of its choice, act as the computer toward the paired phones, and press "Allow" in the panel (on Linux with X11, not usually with Wayland). On macOS: only after a question of the OS. On each OS it can read the database, as today | Not a boundary of this app (PRD 12). The signals of section 9.7 |
| The tool that signs the iPhone app (AltStore, Sideloadly or another) | It gets the Apple ID login of the user and the app file, and installs what it signed | The user chooses it. The README names the risk (section 20.2) |

### 19.3 What we say in the UI and on the documentation site

- "A paired phone can do almost all that you can do at this computer. Pair only your own phone."
- "The company that runs the relay can see your IP address and when you use the app, but not what you write. A relay that does not follow its protocol can also show all the IP addresses of this computer, also those of your local network, to a device of its choice."
- "While remote access is on, a device that knows the address of this computer in the app can find its IP addresses. A removed phone and a person who saw the QR code know this address."
- On Windows and Linux, next to the switch and in the question "Turn on remote access?", so that the user reads it before the switch goes on: "On this system, a program that runs as your user can turn on remote access and let in a device of its choice. An agent is such a program when it runs a command with no sandbox: on Full auto, after 'Allow once' or an 'Always allow' rule, and each allowed command of a Codex agent. The app tells you at each start which phones are paired."
- Next to "Own relay" (**added by the owner decision of 30 December 2026**, issue #598: one more sentence, and no other text of this section changes): "With an own relay, the app still uses the public lookup service of the company behind iroh, so that a phone can find this computer: that service gets the URL of your relay, and it sees the IP address of this computer and when remote access is on." This is what the code does: with an own relay, the endpoint of the computer keeps the preset `N0` of `iroh` (`remote/endpoint.rs`, `NetConfig::public`), and only the relay map changes. The publisher of the preset sends the record of the computer (its relay URL, no IP address: `AddrFilter::relay_only`) to the lookup service of `iroh` over HTTPS at each change and every 5 minutes while remote access is on. A phone asks the lookup service for that record when its stored relay does not work (section 10).
- "If you lose your phone, remove it at the computer as soon as you can. From the phone app you cannot let a phone in, only remove one."
- The site pages (`site/guide/phone.md`, `site/guide/remote-access.md`) also say the limits of section 9.5 (a question of macOS after an update) and of section 17 (notifications only while the app runs). The README keeps a short section with links to them, and its privacy points have the sentences above on the relay and on the address of the computer.

### 19.4 Other rules

- The phone webview has the strict policy of the desktop, no remote address, and no permission of a plugin: not a camera plugin (the barcode plugin on iOS, the scan plugin `mobile/plugins/scan` on Android, #647), not biometric, not notification. The phone Rust calls the plugins. It renders the text of agents with the same safe renderer. It also has no permission to read a file or an asset: the third-party notices come from the command `phone_third_party_notices` of the phone app (section 20.1). This rule forbids the permissions of a plugin, of the file system and of the assets in the webview, not the permission of a command of the phone app itself, such as `allow-phone-third-party-notices`.
- The phone never logs a message body, the arguments of a call, a secret or a QR text, at any level. The desktop keeps its rule (bodies only at debug level), and never logs a secret or a QR text, at any level. The phone log stays on the phone; "Copy the log" is an action of the user.
- A call from a phone writes a log line with the command name and the short key of the phone at info level for each change.
- The remote part gives the core no new `unsafe`.
- The phone crate forbids `unsafe` code. The lint does not report code that a macro of another crate makes, and in two named places a macro of Tauri expands `unsafe` code into the crate:
  - The entry point `tauri::mobile_entry_point` on `run` in `mobile/src-tauri/src/app.rs`: the start function of iOS and the JNI functions of Android. Each Tauri phone app needs it. It is in the code since issue 3.1.
  - The iOS plugin binding `tauri::ios_plugin_binding!` in `mobile/src-tauri/src/ios_binding.rs`: it loads the Swift class of the barcode plugin, so that the phone Rust can call the camera on iOS (owner decision of 30 December 2026, issue #613). The file holds only the macro call. These are the two places for a macro of Tauri. Macros of other crates can also expand the keyword (for example `tokio::select!`); the lint does not report them.

  `mobile/src-tauri/tests/one_binding.rs` reads each `.rs` file of the crate folder and of the local plugins in `mobile/plugins/` (the insets plugin of section 14.1 and the scan plugin of #647). It fails when one of the two macros is in another place, when another file has `unsafe`, an inner macro of the two (of Tauri, tao or swift-rs), an include or a path attribute that is not in its allow list, when the crate gets a new direct dependency or a direct dependency moves to another table (it reads `Cargo.toml` as TOML and compares each dependency with its table: the barcode plugin only for iOS, the scan plugin only for Android, `toml` only for the tests; #647), or when a local plugin has no `unsafe_code = "forbid"` or a new direct dependency.
- An agent for a security review reads the whole diff of the epic before the release (issue 5.1).

### 19.5 The camera scan: ZXing core on Android, AVFoundation on iOS

The owner decided on 31 December 2026 that the Android scan uses an open-source decoder and no ML Kit (#647). The Android app holds no library of Google Play services, of ML Kit, of Firebase or of the data transport of Google.

- Android. The local plugin `mobile/plugins/scan` (section 24, #647) uses CameraX (Apache-2.0) for the camera and ZXing core 3.5.3 (`com.google.zxing:core`, Apache-2.0) for the decode, QR codes only. ZXing core is a plain Java library: it needs no Google Play services, downloads no model and sends no data. The plugin keeps the CameraX code and the permission flow of `tauri-plugin-barcode-scanner` 2.5.3 (copied code under Apache-2.0 or MIT, in `scripts/notices/vendored.json`). The notices of the `.apk` give ZXing core with the Apache text and the NOTICE of its source repository (section 20.1).
- iOS (#613). The phone app uses `tauri-plugin-barcode-scanner` 2.5.3, now only as an iOS dependency. Its Swift code decodes with `AVCaptureMetadataOutput` of AVFoundation, a part of iOS. The `.ipa` holds no library of Google, and the iOS notices list the plugin only as a crate.
- Two checks keep it so in each Android release build (`mobile.yml` `android_release`, `release.yml` `android`). The reviewed list `scripts/notices/android-libraries.json` (#611) is for the notices: it names each library and version of the resolved classpath, and the build fails on each difference. `mobile/scripts/scan-checks.mjs libraries` (#647) is the rule of the owner: it fails on each library of the groups `com.google.android.gms`, `com.google.mlkit`, `com.google.android.odml`, `com.google.android.datatransport` and `com.google.firebase` (and each group under one of them), also when a person adds one to the reviewed list, and when ZXing core is not on the classpath. `scripts/scan-checks.test.mjs` checks that the reviewed list agrees with that rule. No entry of `scripts/notices/allow.json` allows the terms of Google, so a library under them also fails the notices.
- Before #647, the barcode plugin decoded with ML Kit through `com.google.android.gms:play-services-mlkit-barcode-scanning` 18.1.0. Its POM named the ML Kit Terms of Service (not an open-source licence), the decoder needed the model of Google Play services, and ML Kit sent diagnostic and usage data to Google (<https://developers.google.com/ml-kit/android-data-disclosure>, read on 31 December 2026). That decoder brought 17 libraries; #647 removed each one (section 20.1). No release shipped them.

## 20. Builds, keys and CI

### 20.1 The apps

- Name "AI Chatrooms", identifier `dev.aichatrooms.phone`, in `mobile/src-tauri/tauri.conf.json`. The version is that of the desktop app; the version check of the release covers it.
- Android: one `.apk` for arm64, about 60 MB in `vibe-code`. Needs JDK 21 (the Gradle version there does not run on JDK 25). The key of the phone is wrapped by the Android Keystore.
- iPhone: an `.ipa` with no signature, about 7 MB in `vibe-code`. Needs the framework `SystemConfiguration`, or the link fails. The key is in the iOS Keychain, for this device only.
- **Backups.** The key of the phone and its list of computers are not in a backup: on Android `allowBackup="false"` and data extraction rules that leave out the app files; on iOS the Keychain entry "this device only" and the files marked as excluded from the backup. A restored key that the new phone cannot read would leave the app stuck. If the phone still finds a key that it cannot read, "Start again on this phone" makes a new key and empties the list, and the user pairs each computer again. The rule of the computer ("never replace a key that cannot be read") stays.
- **Third-party notices (#611).** The `.apk` and the `.ipa` hold `THIRD-PARTY-NOTICES.txt`, with the name, the version, the licence and the licence texts of each crate of the program of that target (from the lock file of `mobile/src-tauri`), the Rust standard library, the npm packages of the UI and the copied code of `scripts/notices/vendored.json`. The file lists each production npm package of `package.json`, also a package that the phone bundle does not use: more notices than the bundle needs are not a fault. `scripts/third-party-notices.mjs` writes it with `--target aarch64-linux-android` or `--target aarch64-apple-ios`, with the allow list, the reviewed entries and the failure rules of the desktop file (#605). The apps are separate: the file of a desktop target (`pnpm bundle`, the desktop release jobs) checks only the three desktop targets, and the file of a phone target checks only that target. So a new licence of one app does not stop a build of the other app. So that a PR sees a licence fault of the phone early, the job `phone` of `ci.yml` runs `node scripts/third-party-notices.mjs --check all`: it checks each release target of both apps and writes no file. It also gives the warnings about the unused entries for both apps; a warning does not fail the job, as before #611. That job also runs when `scripts/notices/` or the script changes. A run warns about an unused entry of the data files only when it checked each release target of each app that the entry is for (by the lock files). The crates of the repository (the members of each workspace and the path crates, such as the shared crate) are the app itself and are not listed. An entry of `allowedFor` can have `targets`: then it allows its licence only in the program of those Rust targets. The program of Android holds three MPL-2.0 crates (`wry` -> `dom_query` -> `selectors` and `cssparser`, `cssparser` -> `dtoa-short`), with no change of their code. `allowedFor` allows MPL-2.0 for each of them by name, only for `aarch64-linux-android`, by the owner decision of 31 December 2026. The notices give the licence text of each one (for `selectors`, which has no licence file, the standard text `scripts/notices/texts/MPL-2.0.txt`) and its Source line: its repository and its page of the exact version on crates.io. A fourth MPL-2.0 crate, or one of the three on another target, fails the run. The build jobs then give `--config src-tauri/tauri.notices.conf.json` of `mobile/`, which puts the file in the package: `assets/THIRD-PARTY-NOTICES.txt` of the `.apk` and `Payload/AI Chatrooms.app/assets/THIRD-PARTY-NOTICES.txt` of the `.ipa` (the `mobile.yml` run 52898220389 of 30 December 2026). `mobile/src-tauri/build.rs` puts the same text in the program; the file of another target fails the build, and a build with no file gets no text. The screen "This phone" shows the whole text in the dialog of the desktop ("About", **Third-party notices**), from the command `phone_third_party_notices`, which takes no argument (section 19.4). A build with no file answers `not_found`, and the dialog shows the error. `mobile/scripts/check-apk.sh` and `check-ipa.sh` (so `mobile.yml` and the jobs `android` and `ios` of `release.yml`) fail when the package does not hold exactly one non-empty notices file of its target, or when the program does not hold its whole text (`scripts/check-phone-notices.mjs`). The debug builds of `mobile.yml` have no notices.
- **The Android libraries (#611).** The `.apk` also holds the Java and Kotlin libraries of Tauri, of each plugin and of the app template, from Maven: 108 libraries in the `mobile.yml` run 52964800710 of 31 December 2026 (its `.apk` has 3,246 classes, and the native libraries of CameraX next to the program), and 92 after #647 (the runs of PR #651): the decoder of the barcode plugin brought 17 libraries of Google (section 19.5), and the scan plugin brings ZXing core. `scripts/notices/android-libraries.json` is the reviewed list: the coordinates, the licence from the POM (a person checked it), and the files of the jar or aar that the standard texts do not cover (the NOTICE files of Jackson, the licence of libyuv, the licence of Chromium, and the NOTICE of the source repository of ZXing core, whose jar has none but whose PDF417 and Data Matrix encoders come from Barcode4J), under `scripts/notices/android/`. The Android file has the section "Android libraries in the program". The Android release jobs (`mobile.yml` `android_release`, `release.yml` `android`) copy `mobile/scripts/android-libraries.init.gradle` to `~/.gradle/init.d/`. Before the first task of the app module (`preBuild`), it writes the resolved release runtime classpath (`universalReleaseRuntimeClasspath`, with the versions that Gradle selected, not the declared ones) to `mobile/src-tauri/target/android-libraries.txt` and runs `node scripts/android-libraries.mjs --check`. The check fails the build on each library with no reviewed entry and on each entry that the build does not resolve, so a plugin that raises a version needs a new entry. A local `.jar` or `.aar` (`files(...)`, `fileTree(...)`) is no component of the classpath, so the init script fails the build on each such dependency of a configuration `implementation`, `api` or `runtimeOnly` (also of a variant) of each project. `check-apk.sh` fails when the list is missing or newer than the `.apk`, and checks it again, so a package from a build without the init script fails. A POM can leave out code of another project that the jar or aar holds: the review also reads the class packages of the release `.apk` (`dexdump`), and each package with a readable name must map to a listed library, to Tauri or to the app. `mobile.yml` uploads the list as the artefact `android-libraries`. The same release jobs also run `mobile/scripts/scan-checks.mjs libraries` (#647, section 19.5): the reviewed list is for the notices and names each library and version, and that check is the rule of the owner by group (no library of Google Play services, ML Kit, Firebase or the data transport of Google, and ZXing core present). 89 libraries are under Apache-2.0, `androidx.camera:camera-core` under Apache-2.0 AND BSD-3-Clause (libyuv), `androidx.webkit` under Apache-2.0 AND BSD-3-Clause (the package `org.chromium.support_lib_boundary` of Chromium, which its POM does not name), and `jackson-core` under Apache-2.0 AND BSD-2-Clause AND MIT (FastDoubleParser). Each one is under an open-source licence: no entry of `allowedFor` names a Maven library.
- **An old notices file (#611).** The phone file has the line `Inputs: sha256:<SHA-256>` of its inputs: the lock file and the manifest of `mobile/src-tauri`, `rust-toolchain.toml`, `package.json`, `pnpm-lock.yaml`, `scripts/notices/` and the two scripts. `scripts/check-phone-notices.mjs` compares it with the tree, so an old file of the same target fails `check-apk.sh` and `check-ipa.sh`. The script also takes the one notices file from the list of a package (`--pick`; none or two fail), and fails when the file of an Android target has no Android libraries.
- `vibe-code` had to hold the crate `libc` below 0.2.190 for iOS, because of `num_threads` 0.1.7. Version 0.1.8 is there now: try without the limit first.

### 20.2 Signing

- **Android.** A new key, made by the owner on his own machine with a backup in two places (owner step P0). Do not use the key of `vibe-code`. Android refuses an update that another key signed, so a lost key means that each user must remove the app and pair again. The key goes into the secrets of the environment for releases, and only the signing step gets it. The step checks the fingerprint of the certificate against a value in the repository (`mobile/scripts/android-cert.sha256`). With no key and no such file, a release has no `.apk`; with only one of the two, the job `sign_apk` fails. A proof run (`signing_proof`, `docs/design-updater.md`, section 10.2) also runs the job `sign_apk_proof`: the steps of `sign_apk` with no environment, a throwaway key that the job makes in a temporary folder, and its fingerprint in `android-cert.sha256` of the checkout folder of the job (never in a commit). So the checkout, `sign-apk.sh`, the fingerprint check and the hash steps run before the real key exists.
- **iPhone.** No signature. The user signs the `.ipa` with a tool like AltStore or Sideloadly, on a Mac or a Windows computer, with their Apple ID. The README says:
  - With a free Apple ID, a signature lasts 7 days. Then the user signs the app again with the computer. AltStore can do it from the phone only while its helper program (AltServer) runs on a computer on the same Wi-Fi. So a trip of more than 7 days ends the use of the app until the user is back.
  - A free Apple ID can have 3 such apps on a device (AltStore counts as one) and 10 app identifiers in 7 days.
  - iOS 16 and later need Developer Mode on the phone (Settings, Privacy & Security) for such an app. This is from general knowledge; the Apple text was not found (section 24).
  - The signing tool gets the Apple ID login and the app (section 19.2). Use a tool that you trust.
  - At the first start the phone asks for "Local Network" access. Without it, a direct path on Wi-Fi does not work, and the relay works.
  - The pairing should stay when the same Apple ID signs again; the owner step proves it (section 21.4, step 13).
- **Android from 2027.** Google starts to require a registered developer for each app on certified phones. It started on 30 September 2026 in Brazil, Indonesia, Singapore and Thailand, and comes "in 2027 and beyond" for all countries. The vendor pages do not agree on these four countries: the FAQ says that only some stores are affected now, and the guide for small accounts says that an app that is not registered cannot be installed there. Then an app that is not registered needs a long way with a wait of 24 hours, one time for each phone. Owner decision 3 (29 December 2026): no registration and no store; the app is for developers, who install it with the developer tools or build it from source (section 23).

### 20.3 Where the jobs run

A PR runs three jobs in parallel today: Linux 16 to 22 minutes, macOS 22 to 28, Windows 30 to 38 (29 December 2026). Total time is that of Windows. The rule: the mobile jobs must not make a PR slower.

| When | What | Time |
| --- | --- | --- |
| Each PR, in `check:ci` | The shared crate and the remote tests of the desktop (in `test:rust`), the UI tests of the phone layout (in `test`) | Less than 1 minute more in each job (estimate) |
| Each PR, in the Linux job after `check:ci` | The phone bundle with Vite (`build:phone`), as `build` runs there today | About 1 minute, in the job that ends first |
| Each PR that changes `mobile/`, `src-tauri/remote/`, `src/phone/` or the lock files | One more Linux job in parallel: format, clippy and tests of the phone crate on the host | 5 to 15 minutes, below Windows |
| PRs into `main`, tags `v*`, by hand | `mobile.yml`: the build and one start on an emulator (Android) and a simulator (iPhone) with a mock computer, with a screenshot | 10 to 25 minutes in `vibe-code` |
| `release.yml` | The signed `.apk`, the unsigned `.ipa`, their hashes and the attestation, by the same path as the desktop files | About 12 minutes in parallel to the other builds |

| Each week, on `develop` | `mobile.yml`, so that a break of the phone build shows between releases | As above, in no PR |

Also run `mobile.yml` by hand on `develop` after each issue of waves 3 and 4. The mobile jobs add the Android and iOS targets to the toolchain of `rust-toolchain.toml` with `rustup target add`. The file does not list them, so the desktop jobs do not download them. The mock computer has recorded answers in the phone app, only in a debug build with a feature. So a start in CI contacts no relay.

## 21. Tests

### 21.1 With no phone and no network, in CI

| Test | Proves |
| --- | --- |
| `remote_surface.rs` | Section 5.1, and the snapshot of section 7.5 |
| `remote_loopback.rs` | The real client and the real bridge in one process over 127.0.0.1, with no relay and no lookup, a core with `FakeDriver`: pair, connect, post, read, an approval, a revoke. Issue #638: two UDP forwarders make two direct routes and force a refused Retry token; the client dials again at once one time, then with a new endpoint with the same key, and stops after 3 connects; a close of the network before the change of the endpoint leaves the closed endpoint in place |
| `remote_order.rs` | Two phones and the window see the same order of state events under load. A property test |
| `remote_slow.rs` | A slow link: the lanes stay bounded, a large answer does not hold up an event, the window and the hub do not wait. It prints the bytes of the open of a room. Issue 2.1: the slow link is a phone that reads slowly, so QUIC flow control holds the computer back. A UDP proxy with a delay does not work on 127.0.0.1, because the hole punching of `iroh` finds the direct address of the phone and leaves the proxy |
| `remote_ledger.rs` | A break at each point of a change: it runs one time. A new `bootId`: it is not sent again. A confirmation for other arguments is refused. The ledger and the lanes stay inside their byte limits. Issue #638: a change of a session that a new connection took over runs one time, and the reserve of the call bytes is whole again |
| `remote_pairing.rs` | Each step, each wrong order, each time limit, two phones at the same time, the lost last answer, the device that loses the race, a name with format and direction characters. Issue #638: a phone with no free slot takes over the slots of its key and its old session (`Replaced`); a key that is not in the list takes over nothing; a session that was taken over after its `Hello` does not replace the newer one (the order is forced by a hold of the test) |
| `remote_settings.rs` | A changed file, an old copy, a stop between the two writes, a locked store: remote access stays off, and the file stays. A connection does not write the signed file. The start notification of section 9.7 names the phones of the file |
| `remote_off.rs` | Off: no endpoint and no socket. No variable, no argument and no file of a repository turns it on |
| `remote_relay_filter.rs` | The rules of section 8.5 with a relay server inside the test process, on 127.0.0.1 (as `spikes/remote-filter/`): an unknown key gets no answer outside and inside a pairing window; the pairing key passes only in its pairing window, and a session for `aichatrooms/pair/1` whose handshake proves another key is refused; a connection that the filter accepted by a key in the list, whose handshake proves another key, is refused (the case `relay-lies` of the spike); a device key equal to the pairing key or to the key of the computer is refused; a stalled handshake frees its slot; four paired phones in sessions with no relay leave the slots of strangers free, so a pairing still works; a paired phone connects 7 times in a minute with no relay and through the relay, a stranger still gets no answer after 5 tries from one address while a paired phone connects from it, and a removed phone counts as a stranger (issue #628); a take-over at the key check of a paired phone ends a stalled handshake of its key long before the time limit of the handshake (issue #638) |
| `architecture.rs`, `tauri_hardening.rs` | Section 4.2; no new permission of the main window; the policy of the phone, and no plugin permission for the webview of the phone |
| Two forms (issue 1.3) | A stale edit form and a stale defaults form cannot write the old preset back; the switch of #500 the same |
| Frontend | The approval shows the choices of the core with the same words in both forms, and sends only an ID; a room with the switch of #500 shows "Full auto" at each place of section 16.3. Each screen of section 14.2 with the fake core in the phone form; no text only on hover; two screens (section 11.2) |

No test in CI contacts a public relay or the lookup service. The endpoint of a test has no relay and no lookup, and a test checks that the default of tests is so. The one exception is `remote_relay_filter.rs`: it starts its own relay server inside the test process, on 127.0.0.1, and its endpoints use only that relay (`RelayMode::Custom`). It needs `iroh-relay` with the feature `server` and `iroh` with the feature `unstable-custom-transports`, as dev-dependencies of `src-tauri` only: the app does not get them.

**Changed by issue 1.1.** `remote_relay_filter.rs` needs only `iroh-relay` (features `server` and `test-utils`) as a dev-dependency, not the feature `unstable-custom-transports` of `iroh`. The relay that lies is the relay client of the spike with the key of P; the device B dials a plain UDP socket of that client on 127.0.0.1 as a direct address of the computer, in place of a custom transport. For the computer it is the same: the packets come through the relay with the ID of P, and the handshake proves the key of B. A count of the accepted `Incoming` is the control: the test fails when the packets of B do not reach the filter. The phone side of the tests is raw frames (`remote::pairing::test_phone`, with the feature `test-support`), not the client of issue 1.2.

### 21.2 In a browser

`pnpm dev:phone` runs the phone UI with the fake core in a browser window of the size of a phone. It needs no emulator and no Tauri. The agents use it for the layout.

### 21.3 Emulator and simulator

Section 20.3. They prove that the app starts, that the web worker of the renderer runs under the strict policy, and that a room draws.

### 21.4 What a person must test on real phones

One session with an Android phone and an iPhone before the release (owner step P1). The plan was that the release waits for it; by the owner decision of 1 January 2027 at the end of this section, the session comes after `v0.2.0`. Each step gets a result in `docs/phone.md`: passed, failed or not done.

1. Install the `.apk`. Sign and install the `.ipa` with a free Apple ID.
2. Pair on Wi-Fi. Pair on mobile data. Refuse one pairing.
3. Read a room, send a message, answer an approval, create a room with the wizard, change a setting.
4. Go from Wi-Fi to mobile data during a turn. Put the phone away for 10 minutes and come back.
5. Restart the computer with start at login. Give it a new IP address.
6. Close the window at the computer: the phone goes on. Let the computer sleep: the phone says so.
7. Face ID, fingerprint and PIN for a risky action: "Always allow" for each `git commit`, and the switch "Full auto for every agent" on and off. Compare the words with those on the computer. The app lock.
8. The camera, the keyboard, the back gesture, the safe areas, the phone on its side.
9. A notification with the app behind another app. See when it stops.
10. Remove the phone at the computer while it is connected.
11. Update the desktop app on macOS: see which questions macOS asks. Also with "Restart when they finish" and the phone connected.
12. The question of the Windows firewall, the question of macOS for the local network, and the question "Local Network" of the iPhone. Developer Mode on the iPhone.
13. After 7 days: sign the `.ipa` again. The pairing must stay.
14. Start at login on macOS (issue #624, limit #631): turn the switch on, then turn "Allow in the Background" off for the app in System Settings, then look at the page. Record what the switch shows (today: on), and whether macOS shows a "background item added" notice at the turn on.

Step 13 needs a week, so start with the iPhone. The release does not wait for step 13; the site page "The phone app" says "not verified" until it is done.

Owner decision of 1 January 2027, in the words of the owner: "We can push this without testing phones". So `v0.2.0` does not wait for this session. The session (owner step P1, #536) stays open and comes after the release. The steps above stay as they are, and `docs/phone.md` keeps the result "not done" for each step until the session runs. `v0.2.0` was published on 1 January 2027 with P1 open, and #536 has no milestone now.

## 22. Changes of earlier contracts and of the PRD

| Rule of today | Change |
| --- | --- |
| "The app has one window", a close ends the app (PRD 11; `lib.rs`) | Section 13.1, only while remote access is on |
| "The app stores no credentials" (`AGENTS.md`, PRD D3 and 12) | Section 9.3 |
| "Remote or multi-user use" and "mobile clients" are non-goals (PRD 1) | A second screen of the same person is in the scope from `v0.2.0`. Several users stay out |
| "Local only" (PRD 12) | It stays true for the bus server. Remote access is a second way in, off by default |
| `EventSink` has one sink for the UI (`docs/design.md`) | `FanoutSink` (section 6.2) |
| `read_transcript`, `read_turn` | One optional argument (section 6.5) |
| "The view shows each text in full, with no click" (`docs/design-agent-view.md`, section 4.6) | Only on the phone: a tap for a tool result over 2 KiB |
| "Each worktree has its own data" (`AGENTS.md`) | A debug build also has its own remote key there, in a file |

| `ErrorKind` has 7 kinds | A new kind `conflict` (section 11.2, decided by the owner on 29 December 2026) |

The PR of this design changes the PRD (sections 1, 2, 5, 11, 12, 13 and 14). `AGENTS.md` changes with the first code issue, because it describes the state of the code.

### 22.1 What this design needs from other issues

| Issue | Needs |
| --- | --- |
| #485, the updater (PR #501) | Each command and event of the updater is desktop only, in the surface (section 5). `update://changed` stays outside `FanoutSink` (section 6.2). Before a restart, the shutdown stops remote access with the reason "update" (section 7.3). When remote access is on and the app has the ad hoc signature on macOS, the dialog says: "After the restart, the phone cannot connect until somebody types the password at this computer." This matters most for "Restart when they finish". The update notice says "Update the phone app too" when the minor version changes (section 7.5). The updater design owns the fixed certificate for macOS (section 9.5). Its issue U1 and issue 0.2 here edit the same glue files: the orchestrator orders the two waves 0 |
| #499, wide "Always allow" | The choices are data of the approval, made by the core, each with an ID; the core takes only a choice that it offered (section 16.2) |
| #500, the Full auto switch | A command or field that changes only the switch, with the state that the form loaded; the state in `RoomSummary`; no bus tool (section 16.3) |
| #431, private bus identity | Nothing. This design does not depend on it |

## 23. Decisions that only the owner can make

**Each decision of this section is decided by the owner on 29 December 2026** (the comment with the table of decisions on issue #486). The column "Recommendation" keeps the proposal of this design; the column "Decided" has the answer of the owner.

| # | Question | Recommendation | Decided (29 December 2026) |
| --- | --- | --- | --- |
| 1 | While remote access is on, does a close of the window keep the app running in the tray? | **Yes.** Else the phone loses the computer with each close. With remote access off, nothing changes | **Yes.** |
| 2 | Which relay do we use? The free public ones ("development and hobby use only", no promise, and the vendor recommends against them for "sensitive or confidential data"), a paid one for 19 USD each month, or one of your own | **The free ones for `v0.2.0`**, called a preview in the README, with a setting for an own relay and the vendor sentence in the README. Our content is encrypted from end to end. Look again when more people use it | **As `vibe-code` does:** the public relays of the `iroh` preset, with a setting for one relay of the user. No paid relay. The README has the sentence of the vendor on the public relays |
| 3 | Do you register the Android app with Google? Full account: 25 USD one time and an identity check. Free account: at most 50 phones | **Not for `v0.2.0`. Decide in the first half of 2027**, before it applies everywhere. Until then the `.apk` installs as today, perhaps not in the four countries of section 20.2 | **No. No store and no registration, for Android and for the iPhone.** The app is for developers: they download the files of the release page, or build from source and use the developer tools to run the app on their own phone. The docs give both ways (`adb install`, a build from source with Xcode), as `docs/phone.md` of `vibe-code` does. This is not a question for 2027 any more |
| 4 | May the app store its own keys for remote access in the key store of the OS? This is an exception to the rule "The app stores no credentials" of `AGENTS.md` (section 9.3) | **Yes.** A connection to a fixed public key needs a secret key that stays. It is not a login and not a key of a provider. Issue 0.1 waits for this answer | **Yes, as `vibe-code` does.** The owner approved the exception to the rule "The app stores no credentials" of `AGENTS.md`, only for the keys of remote access (section 9.3) |
| 5 | Pairing and turning remote access on only at the computer? And may a paired phone take rights away: remove another phone, and turn remote access off? | **Yes to both.** Only the computer lets a phone in. A second phone can then remove a lost one. The cost: a user with one phone, who loses it while away, can do nothing until they are at the computer (section 8.4) | **Yes to both.** |
| 6 | On the phone, a tap to load a long tool result, in place of the automatic load of the desktop? | **Yes**, because of mobile data | **Yes.** |
| - | The iPhone with no paid Apple account | | **Ship it, as experimental:** an unsigned `.ipa` in the release, as `vibe-code` does |

Decided by the owner on 29 December 2026:

- Remote access ships on Windows, Linux and macOS in `v0.2.0`. The owner read the limit of section 9.6 before the decision ("ship remote access on windows, linux and mac"). The warning of section 19.3 and the signals of section 9.7 are built on each of these systems.
- A save does not write back a preset or the switch of #500 that changed on another screen: the compare of section 11.2, as the review of PR #502 gave it.

Not a decision of this design: the fixed certificate for macOS. The updater design owns it (section 9.5).

You also make the Android signing key and keep two backups (owner step P0).

## 24. Not verified, and open

Not verified:

- The Android libraries (#611, section 20.1): the list is the resolved classpath of Gradle. A review of the class packages of the `.apk` found code of Chromium in `androidx.webkit` (BSD-3-Clause) that its POM does not name; most other classes have names that R8 shortened, so no review can map them. `dexdump` shows classes of Jackson, CameraX, ML Kit and Google Play services in the `.apk` of run 52964800710. After #647 (the `mobile.yml` run 52989104608 of PR #651, a temporary step), the `.apk` has 2,357 classes; each package with a readable name is of a listed library (AndroidX, CameraX, Material, Jackson, `org.chromium.support_lib_boundary` of `androidx.webkit`), of Tauri (`app.tauri`) or of the app (`dev.aichatrooms`). No class has a name of `com.google.android.gms`, `com.google.mlkit`, `com.google.firebase`, `com.google.android.datatransport` or `com.google.android.odml`, and R8 renamed each class of ZXing core. The native libraries are the program of the app and the two libraries of CameraX. R8 renames most classes (1,859 of them), so nobody matched each class of the `.apk` to a library; the check of the classpath (section 19.5) is the proof that no library of Google Play services or ML Kit is in the build.

- `RouterBuilder::incoming_filter` of `iroh` 1.7.0: spike S0 (#518) showed, on macOS with loopback addresses only, that a device that the filter ignores or refuses on a relay path gets no direct address (section 8.5). Not verified: a real network (LAN, IPv6, NAT, a public relay), Windows and Linux, a later `iroh`, the outcome `Retry`, a connection with no relay, the pairing key and the counts of section 8.5. A relay that lies about the endpoint ID can let a device learn the addresses; the spike showed this with a relay client that carries the packets of another device (section 8.5, point 6).
- If a command in the sandbox of Ask or Edit in worktree can reach the key store on Linux (D-Bus) or Windows (the Credential Manager) (section 9.6). Issue 5.1 read the source of codex-cli 0.177.4 and ran nothing: on Linux the sandbox refuses each `connect`, so by the source a Codex command cannot reach D-Bus, unless the Codex settings of the user have a network proxy and allow all Unix sockets (section 9.6); on Windows the answer depends on the sandbox setting of the Codex settings of the user, and with `unelevated` it is probably "yes". A Claude Code command on these presets runs with no sandbox. No run: CI has no Codex CLI and no login, and the check needs the real sandbox of the CLI.
- The clock of the time away of the app lock (issue 5.1, section 16.1). `mobile/src-tauri/src/clock.rs` reads `CLOCK_BOOTTIME` on Android and `CLOCK_MONOTONIC` on iOS, with the safe `clock_gettime` of `rustix`. The Linux man page and the Android docs say that `CLOCK_BOOTTIME` counts the time of a sleep and that nobody can set it. The Darwin man page says that `CLOCK_MONOTONIC` goes on while the system sleeps and that only `CLOCK_REALTIME` can be set. The rule of the wall clock stays as a second rule. The host tests drive a clock of the tests, and `mobile.yml` builds the code for each phone target. Not verified on a phone (the owner session, #536): that the iOS `CLOCK_MONOTONIC` does not move when the user sets the clock, that it goes on while an iPhone sleeps, and that the Android `CLOCK_BOOTTIME` counts the deep sleep of a phone.
- The Android store of `keyring` 4: if it uses the Android Keystore to wrap the key (section 9.4).
- The Apple text on Developer Mode for an app with a development profile (section 20.2).
- Each behaviour on a real phone, on mobile data and through a relay. No relay was contacted for this design.
- Issue #638, the connect over more than one route and the take-over (section 8.5). The tests run on 127.0.0.1 only: two UDP forwarders make two direct routes, and they force the order of the packets that makes `INVALID_TOKEN`. Not verified: how often a real network gives the race (an estimate from the source of `iroh`: a few percent of the connects with two direct routes of about the same delay, for example IPv4 and IPv6 on one Wi-Fi; rare with one direct route and the relay; not with the relay only); that the new endpoint of a real phone then connects by a public relay; the time of a new endpoint on a phone; the two costs of a refused connect on the computer (the slots of strangers and the tries of the address, and the relay copies that fill both slots of the key, so that the new endpoint connects only after about 10 to 13 s), which no test shows, and no test with a relay that the new endpoint connects by the relay only; two real devices with one key; the move of a live connection to another route that still works (no test covers it since the fix of #639); the take-over with a real phone that comes back from the background on Wi-Fi and on mobile data. The owner session with real phones (#536) must show these. The count by source address takes each IPv6 address alone; a count by prefix is for a later issue. Issue #639: `iroh` can move a live connection to another route that it learned (the computer gives its own addresses as candidates of the NAT traversal), so a connection ends at its idle limit only when each route is gone. The test of a lost connection (`remote_scenario.rs`, `Cut`) therefore gives the phone one route only.
- The build of `iroh` 1.7 with Tauri 2.13 for Android and iOS. `vibe-code` used `iroh` 1.3.
- The questions of the macOS keychain after an update, and that a certificate made by the owner removes them (the updater design tests it).
- That the default button of the dialog plugin can be "Do not allow" on each OS, and how the panel looks with a hidden window. Issue 1.1 found no option for it in the plugin 2.9 (section 8.2).
- The store of the OS of issue 1.1 (`keyring` 4.2, `OsStore`): only a release build uses it, and no test or dev run touched a key store of the OS. The map of its faults (section 9.4) is read in the source of the stores, not run on macOS, Windows or Linux. One owner step before the release: a "Deny" in the macOS panel gives one panel and the state "refused".
- `iroh` 1.7.0 logs endpoint IDs in full below `info`: at debug the ID of its own endpoint (on the phone also the pairing endpoint), at trace each key that it maps (on the computer also the public pairing key). Issue 1.1 caps the targets `iroh`, `noq`, `netwatch` and `n0_` at WARN in `logging.rs`, also when `RUST_LOG` names them, so these lines never reach the log of the desktop app. Their INFO and WARN lines show at most the short form of an ID (10 hex characters). The phone app (issue 1.2) needs the same cap.
- Linux, "Keep the computer awake": the logind lock `idle` is a hint to the desktop. A desktop that does not read it can still suspend an idle computer (no Linux desktop ran the app). The app does not take the lock `sleep`, because it also holds a suspend that the user asks for (13.3).
- The login item (issue #624): only a change of the user writes it. On Windows the `enable` of `auto-launch` 0.6.1 also writes the "enabled" value of `StartupApproved\Run`, so a turn on of the switch turns on again an entry that the user disabled in Task Manager; that is the wish of the user. On macOS each turn on of the switch writes the launch agent again; not verified if macOS then shows a "background item added" notice (an owner step of PR #601). No read or write of a real login item ran in a test, on any system.
- The read of the login item (issue #624, open in #631). On macOS and Linux `tauri-plugin-autostart` 2.7.0 reads only that the file of the entry exists: the switch "Allow in the Background" of System Settings (macOS 13 and later) and a desktop that turns an entry off with a key in the file are not seen, and the page then shows "on". The plugin has no `SMAppService` mode. The read does not compare the path of the program in the entry: a moved app or AppImage reads as "on" with an entry that names the old file, and only a turn off and on of the switch writes it again. On macOS and Linux the crate reads with `Path::exists`, so a failed look-up (a folder with no search access) reads as "off", and the settings of the app follow it; the entry itself does not change. Owner step (section 21.4, step 14).
- Wayland: GTK cannot see that a window is minimized, so after a close (a minimize) the module sees the window as shown and forgets that it is away. When remote access then ends, the window does not come back by itself. It stays minimized in the task bar, so the user is not trapped.
- The tray icon is the full-colour icon of the app (`default_window_icon`), not a template image on macOS, so it does not follow the dark or light menu bar. A bundle with no window icon would give a tray with no icon.
- That the tray works in the AppImage and on desktops with no tray area. Issue 2.3: each call of the OS of section 13 (the tray, the hide and the minimize, the panels, the login item on each system, the sleep lock on each system) ran only as a fake in the tests; the release workflow checks the library of the tray in the `.deb` and in the AppImage, and its smoke test does not turn on remote access, so it shows no tray.
- The web worker of the Markdown renderer in the Android webview under the strict policy.
- That iOS keeps the key when the same free Apple ID signs the app again.
- The speed limit of the public relays. The vendor gives no number.
- If a direct install of the `.apk` works today in the four countries of section 20.2.
- The version 0.1.8 of `num_threads` on iOS (section 20.1).
- The types of #499 are in `docs/design-always-allow.md`, section 8, and the types of #500 in `docs/design-m3.md`, section 19. Both merged after this design was written (#514, #516). Section 16 says what this design needs from them. The names of the update commands are known (section 5.2).
- The times of section 20.3 for this repository: they come from `vibe-code`.
- Issue 3.1, not built, and the reason:
  - iOS: no cover view of its own over the app switcher snapshot (section 12). iOS has no flag such as `FLAG_SECURE`; a native view needs Objective-C or Swift through `unsafe` code, which `AGENTS.md` allows only in `process/platform/` and, for the binding of the barcode plugin only, in `mobile/src-tauri/src/ios_binding.rs` (#613). The UI cover of `phone://cover` is the only part. iOS takes its snapshot after "did enter background", and the phone sends the cover at "will resign active", but a person must check on an iPhone that the snapshot shows the cover (section 21.4).
  - Built by issue #613 (owner decision of 30 December 2026): the camera scan of the pairing code on iOS. The Swift class of the barcode plugin loads through the one binding file of section 19.4, and the phone Rust calls the plugin as on Android, with the same texts. `Info.ios.plist` has the camera text (`NSCameraUsageDescription`), and `mobile/scripts/check-ipa.sh` fails when the `.ipa` does not hold it. The scan covers the whole screen and iOS shows no control to leave it, so the phone ends a scan after 2 minutes and when the app goes to the background, on both systems; the user then types the code. `mobile/src-tauri/src/scan.rs` keeps the state, with host tests and a fake camera: one scan at a time (a second one gets "A scan already runs. Wait until it ends, or type the code that the computer shows."); the time limit also covers the camera question; the camera starts right after the answer to the camera question, with no return event; "Back" on the pairing page ends the scan (`phone_pair_cancel`), and a scan in the camera question then starts no camera; and no `cancel` in the first 2 s of a scan (`scan::LIMITS`), because the plugin gives no "started" event and a `cancel` before its set-up can fail in the barcode plugin (iOS: the app can stop; on Android, before #647, the camera stayed open; the scan plugin of #647 takes a `cancel` at any time). iOS sends `Suspended` ("will resign active") also for a system sheet that does not send the app to the background: the camera question, the Face ID prompt of the app lock, Control Center. With no scene manifest, tao 0.38.1 sends `Resumed` only at "will enter foreground" and `Focused(true)` only when the window becomes key again, and no event at "did become active". So the scan does not wait for a return event: a "going away" in the camera question is the question itself and changes nothing, and a "going away" while the camera runs ends the scan. `Phone::scan_code` holds the lock rules of a scan. The permission step is `scan::permission`. It reads the permission (`checkPermissions`). A decided permission ("granted" or "denied") sends no request. Else the request goes out, and the permission is read again: the answer counts as a camera question (`scan::Permission::asked`) only when the state changed. iOS gives "prompt" also for a camera that the phone does not allow to change (Screen Time or device management), so no question shows; that state stays the same and counts as no question, and so does an error of the second read. Only an answer to a question ("Allow" or "Don't allow") applies the return rule of the lock (`Phone::sheet_answered`), as a return event does: a time away of 5 minutes or more locks, else the cover goes, and the computer hears that the app is in front. The user can answer a question only while the app is in front. With a decided permission no question shows and the plugin answers at once, so a "going away" in that step is a real one, and the answer changes nothing. The answer proves nothing about who holds the phone, so it never ends a time away with no check. The prompt of the app lock has a similar limit after its proof (#649). The camera starts only when the app is unlocked and in front: the check is in the same hold as the start of the camera, so a "going away" comes either before the check (no camera) or after the start (it ends the scan). Each lock ends a scan that runs (`phone_lock` and the return events in `app.rs`), and a code that comes while the app is locked is dropped (`Phone::release`), so that no code goes to the webview while the app is locked. Not verified on an iPhone: which window events come after the camera question, a Face ID prompt and Control Center; the first scan right after the camera question, and a scan right after a Face ID unlock; the scan of a real code, a refusal, the end of a scan at the time limit and in the background; and that 2 s is enough for the set-up of the plugin on a slow phone (the owner session, #536). Not verified on an Android phone: that a permission that `checkPermissions` gives as "prompt" or "prompt-with-rationale" always shows the question (Tauri keeps the state "denied" when Android no longer asks, from the answer of the request), and that a second refusal changes the state. A refusal that leaves the state the same counts as no question: the cover stays until the return event of the activity. Not verified on an iPhone: that iOS shows no question for a camera that the phone does not allow to change. The simulator has no camera. So `mobile.yml` proves the build, the start, and one scan at the start of the simulator build with no camera (`camera::probe`, run by `mobile/scripts/launch-ios.sh`): the scan ends with "No code was read", the way to the typed code, and the app keeps running.
  - Built by issue #647 (owner decision of 31 December 2026, "use the open source decoder"): on Android the scan uses the local plugin `mobile/plugins/scan`, not `tauri-plugin-barcode-scanner`. The Android class of the barcode plugin decodes with ML Kit through Google Play services: the ML Kit Terms of Service and not an open-source licence, diagnostic and usage data to Google, and no scan on a phone with no Google Play services. The scan plugin keeps the CameraX code and the permission flow of the barcode plugin (copied code under Apache-2.0 or MIT, with its notice in `scripts/notices/vendored.json`) and decodes the Y plane of each frame with ZXing core 3.5.3 (`com.google.zxing:core`, Apache-2.0), QR codes only, on a thread of its own. The decoder reads `width` bytes of each row (the row stride of a camera can be larger). It does not turn the frame, because the detector of ZXing finds a QR code in each orientation. The desktop draws the code dark on a light square in each theme (`src/features/remote/remote.css`), but a colour inversion of the whole screen of the computer (a setting of the OS) shows it light on dark, so each fourth frame with no code is also read inverted. The frame of a pairing code holds its secret. The plugin fills its own frame buffer with zeros after each decode and releases it at the end of a scan and at a cancel. During a decode, the decoder library (ZXing) also makes its own short-lived copies of the image, and the plugin cannot clear them. The commands and the answers are those of the barcode plugin, so `scan.rs` and its texts do not change. The first QR code ends the scan, as on iOS: a code that is not a pairing code goes to the app, which shows "This is not a pairing code of AI Chatrooms.". The plugin gives the app only a text of printable ASCII characters (a pairing code has no other): Tauri reads the answer of a plugin as strict UTF-8 on Android and would stop the app on a text that fails that read, so each other text becomes the empty text, which is not a pairing code either. Each scan has its own number: a frame answers only the open scan of its number, and a stop that a frame or a cancel posts closes the camera only while no newer scan started. A `cancel` or a new scan stops a camera that has not started yet, and a phone with no camera gets "No code was read" at once (before: at the time limit). The manifest of the plugin asks for the camera only (no `VIBRATE`) and marks the camera as not required. The plugin has no Rust command and no permission, so the webview can call nothing of it (section 19.4). The iPhone keeps the barcode plugin: it is only an iOS dependency now, and its Swift class uses the camera code of iOS. Proof in CI: the Android release builds of `mobile.yml` (`android_release`) and `release.yml` (`android`) print the resolved release runtime classpath of the app (`universalReleaseRuntimeClasspath`) and fail on each library of `com.google.android.gms`, `com.google.mlkit`, `com.google.android.odml`, `com.google.android.datatransport` and `com.google.firebase`, and when `com.google.zxing:core` is not there (`mobile/scripts/scan-checks.mjs`, with the test `scripts/scan-checks.test.mjs`). They also run the JVM decode test of the plugin (`QrDecoderTest`, the task `testDebugUnitTest`: the Android Gradle plugin 9 makes the unit test task of a library only for the debug build type): a code from the writer of ZXing at 0, 90, 180 and 270 degrees in a frame of 1280 x 720 with a row stride of 1344, a frame with a row stride equal to its width, a frame with no code, an inverted code (read on the fourth frame), the copy of a frame (zeros after each decode, released at the end), and the printable ASCII rule. A host test of the plugin (`mobile/plugins/scan/src/lib.rs`) fails when a file of the plugin names one of these groups. Not verified (the owner session, #536): a real scan with the camera of a phone of the code of 288 CSS pixels on a laptop screen (ZXing core, with no `TRY_HARDER`, may read a small or blurred code less well than ML Kit); the speed of the decode on a slow phone (CameraX drops the frames that come while one is read); the camera question and a refusal on Android, and the `scan::permission` flow on a phone; the release `.apk` after R8 on a device (the keep rules of Tauri keep the class and its commands); a scan while Android makes the activity again (`bindToLifecycle` then fails, and the scan ends with an error); a Windows contrast theme on the computer (an explicit SVG `fill` should stay); a scan of a code that a colour inversion of the screen shows light on dark, with a real camera (the JVM test reads such a frame; the typed code works in each case); that ZXing never gives a text that fails the strict UTF-8 read (the ASCII rule makes the question moot); and a scan on the emulator (no run showed a code to its camera).
  - iOS: the files of the phone (the list of computers, `phone.json`) are not excluded from the iCloud backup (section 20.1). The mark needs `unsafe` code. Keeping the list in the Keychain instead is not a small change: the client of the shared crate (`begin_pairing`, `Challenged::finish`) writes the list as a file through `PairedList`. The key itself is in the Keychain with "this device only". A follow-up before the iPhone leaves "experimental".
  - Fixed by issue #599: the rule "no notice for the room that is open in front" compared room names, because the frame `Notice` had no room ID. The frame now has `room_id`, and the phone compares IDs (section 7.2).
- Built by issue #646: the end of a system sheet on iOS. It ends the limit "no event at did become active" of the #613 entry above.
  - `Info.ios.plist` has a scene manifest with one scene (`UIApplicationSceneManifest`, `UIApplicationSupportsMultipleScenes` false) and no delegate class. tao 0.38.1 gives the scene its own delegate (`TaoSceneDelegate`). So the change needs no code of the app on the native side and no new place of unchecked code (section 19.4 does not change).
  - With the manifest, tao sends `Focused(false)` and `Suspended` at "will resign active", `Resumed` at "will enter foreground" and `Focused(true)` at "did become active". The app delegate then sends no `Suspended` and no `Resumed`. `app.rs` gives each return event to `Phone::back_from`, and `mobile/src-tauri/src/returns.rs` decides which event ends a time away on which system:
    - Android: `Resumed` (`onResume`) and `Focused(true)` end a time away (`Phone::resumed_from`): a time away of 5 minutes or more locks, then the cover goes. This does not change.
    - iOS: only `Focused(true)` ("did become active") ends a time away. After "will enter foreground" (`Resumed`) the scene can stay not active (a question of the system is open), and from that state a trip to the background sends no event: iOS sends "will resign active" only from the active state, and tao sends nothing at "did enter background". So on iOS `Resumed` keeps the time away open and the cover on, and it locks at once when the time away is already at the limit (`Lock::returning`). "Did become active" then applies the full rule once (review of PR #653).
    - So after Control Center or the notification centre the cover goes, with no trip to the background. After a trip, the rooms show only at "did become active".
  - The webview gets no new command. Only an event of the OS or a proof ends a time away.
  - `mobile/scripts/check-ipa.sh` fails when the `.ipa` has no such manifest. `mobile/scripts/launch-ios.sh` proves on the simulator that a trip to the Settings app gives `Suspended`, `Resumed`, then `Focused(true)`, and that the screen shows the rooms again, which on iOS needs `Focused(true)`.
  - The camera question.
    - iOS: the answer ends no time away (`returns::answer_ends_time_away`). The scan waits up to 3 s (`scan::Limits::back`) until the app is unlocked and in front, that is until "did become active" ran the return rule, and else ends with "No code was read". If the question gives its own "going away", `Focused(true)` comes at its end in each case, so the cover no longer stays when the time limit ends the step, when a read fails, or when an answer changes nothing. A trip that starts right after the tap, also inside the request or before "did become active", keeps its time away.
    - Android: the answer still applies the return rule (`Phone::sheet_answered`), because the answer comes before `Resumed` and the camera starts at the answer. The answer now also needs that the one "going away" came before the request returned (`ScanHost::request_returned`). A "going away" after that point is not the question, and the answer changes nothing.
    - The prompt of the app lock keeps its limit on both systems (#649).
  - The simulator run of 31 December 2026 (`mobile.yml`), with the manifest: a trip to the Settings app gives `Suspended`, `Resumed`, then `Focused(true)`, and the rooms show again. A question of the system (the camera question of the record step) gives `Focused(false)` and `Suspended`: SpringBoard keeps the scene not active while the question shows ("systemModalAlert"). Before the manifest, the run logged no event at the camera question, and in some runs `Suspended` at the notification question with no return, so the cover hid the rooms. Nobody can answer a question on the simulator, so the run sets `AICHATROOMS_NO_NOTICE_QUESTION=1`: a debug build with the mock computer then asks no question about notifications (`app.rs`). A release build cannot have the mock computer.
  - Android does not change: the manifest is only in the iOS build, and on Android the request returns only after the "going away" of the permission screen (read in the source of Tauri and androidx), so the new check refuses nothing that the old one took.
  - A scene that iOS ends. iOS can disconnect a scene in the background to free memory. tao then sends `Destroyed`, and `tauri-runtime-wry` asks to stop the event loop, which tao ignores on iOS. When the user opens the app again, iOS connects a new scene, tao sends `RunEvent::SceneRequested`, and no window comes for it. So on iOS the app stops at `Destroyed` (`returns::stops_when_the_window_ends`, `std::process::exit` in `app.rs`), and the next open is a new start: locked when the app lock is on. `Destroyed` also comes when iOS ends the app. The app does not make a new window for the new scene (`RunEvent::SceneRequested`): no run can test that path, and a new start is the state that each part of the app knows (the plugins included). Apple advises against an app that stops by itself, because the user sees a crash; here the app has no scene on the screen.
  - Not verified on an iPhone (#536):
    - That Control Center and the notification centre give "will resign active" and then "did become active" with the manifest, and that the cover goes at their end.
    - Which of these events the camera question, the notification question and the Face ID prompt give, and that "did become active" comes within 3 s of the answer to the camera question.
    - That the start, the first window, the plugins (camera, Face ID, notifications) and the cover over the snapshot of the app switcher (section 12) work as before with the scene life cycle.
    - The lock button on iOS 26 and 27. Reports say that it gives "will resign active", "did become active", "will resign active", then "did enter background". The middle event runs the return rule; the second "will resign active" opens a new time away and puts the cover on again, so the lock holds while that second event comes. Check it with the log lines of the window events.
    - A scene that iOS ends in the background: that the app stops at `Destroyed`, and that the next open is a new start behind the lock. The simulator run cannot end a scene.
    - The notification calls of iOS (the question, a notice, the removal): the simulator run sets `AICHATROOMS_NO_NOTICE_QUESTION=1`, so it reaches none of them. The plugin still loads.
    - The simulator cannot open Control Center.
- Issue 3.1, not verified on a phone: `FLAG_SECURE` through JNI, also after an activity re-creation (the developer option "Don't keep activities"); `KeyguardManager.isDeviceSecure()` through JNI (with no answer the status of the plugin applies); the reload of the webview and `remove_all_active` of the notification plugin in "Start again" (the reload does not wait for the new page, so the rule of issue 4.1 at `phone://locked` stays the first guard); the cover in the snapshot of iOS; the events `Suspended`, `Resumed` and `Focused` on iOS (the phone takes `Focused(true)` as "back in front", because iOS gives no `Resumed` after a system sheet); the key store of Android after a lost Keystore key (the phone removes the store with `Store::delete` of `android-native-keyring-store` 2.0.0 and makes a new one); the answer `passcodeNotSet` of each system (read from the source of the plugin, section 16.1, not seen on a phone); the end of the time away after the prompt of the app itself (the phone takes it when exactly one "going away" came during the prompt and no return took it); and the stop of a pairing in "Start again" (an abort ends the task only at a wait, so a step with no wait can run past the 2 s, and then only the check of the epoch drops its result).
- Issue 4.1 (the screens that only the phone has), the limits:
  - `Reason::WaitsForPassword`: no frame says the system of the computer (the `Welcome` frame has no such field, and issue 4.1 adds none: decision of the orchestrator, 30 December 2026). So the phone never gives this reason itself. After 2 minutes of tries with no answer (`Unreachable`), the phone adds a general hint that does not name a system: "After an update of the app, the computer can wait for a person to type the password at the computer." (section 9.5). The hint does not need the close for an update: in the main case of section 9.5 the person is away, and the phone was locked or in the background and never saw that close (review of PR #626, round 2, P2-C). The sentence starts with "After an update of the app", so it is true in each case. A phone with no network has another reason (`Offline`) and gets no hint. The client sets the link to `Connecting` at the start of each try, so the shell keeps the last reason and the time from which it holds through each `Connecting` (`src/phone/shell/linkMemory.ts`); only `Connected`, another reason or another computer changes them. The sentence of the reason and the buttons stay in their place during a try, and a link that stopped has the heading "No connection" (review of PR #626, P1-A).
  - The camera button of the pairing shows only when `PhoneView.canScan` is true (`phone::CAN_SCAN`: Android and iOS, issue #613). "Pair with a text" works on each system.
  - "Remove another phone": the phone app cannot read the list of phones of the computer (`get_remote_access` is desktop-only). The user types the short key of the other phone (8 hex characters, `pairing::short_key`). The webview sends only this key. The phone Rust checks it (else "The short key of a phone has 8 characters: 0 to 9 and a to f.", with no prompt) and names the phone by it in the prompt: "Remove the phone with the short key "ab12cd34" from "Desk"". So the webview gives no text of the prompt (section 16.1; issue 5.1). `PhoneView.shortKey` gives the short key of this phone (`None` while locked or with no device key). "This phone" shows it, so that the user can read it on the other phone, and refuses it in the field with "This is the short key of this phone. To remove this phone, use Remove this computer." (review of PR #626, P2-B).
  - The room in front (section 6.3, review of PR #626, P2-A). The phone layout of `App.tsx` says the room of a room page (its chat or its view "Agents") through `RoomInFrontContext` (`src/state/roomInFront.ts`). The shell sends it with `phone_interest` only while the app shows (not on the lock screen, the list of computers, pairing or "Connecting"), at each change, `null` when the user leaves the room, and again after each `core://resync`; the client also says the last interest after each `Welcome`. A lock ends the interest: the phone Rust forgets the room (`Phone::forget_room`, at "Lock now" and at the lock after 5 minutes in the background), so the frame of the lock names no room, and after the unlock the UI says its room again. The phone Rust also forgets the room when it opens a computer and at "Start again", so the room of one computer never goes to another one. The background and the return to the front change only `front` (the phone Rust). The desktop gives no function: no call and no new work there.
  - Section 12, "Each action is off" (issue #632), the limits. A message that the user types again by hand, after the error "It is not known if this action was done" or after leaving the page, is a new request: the computer posts it again if the first one arrived. A change that a control starts outside the list of section 12 (a new control of a later issue) is not off until it uses `useActionsOff`. A tap in the 1.5 s before the state starts gets the error of the client and starts no change; a call that needs a proof is refused by the phone Rust before the prompt, so no prompt of the system shows. On a live connection a send has no time limit (section 12, "When the wait ends"): "Sending…" stays until the computer answers or the user leaves. A held send that failed gives its text back one time; when the user leaves the room again before sending, the text goes, as each draft of a page that closes. Not verified on a phone: only Vitest and headless Chrome against `pnpm dev:phone` ran.
  - The system bars and the keyboard of Android (section 14.1, `mobile/plugins/insets`). The Android job of `mobile.yml` runs `mobile/scripts/android-screen-checks.sh` on API 34 and 35, on the emulator image `default` x86_64 with no Google Play services (on `google_apis` Android stopped the app once when a process of Google Play services ended). The verdicts are in `mobile/scripts/screen-verdict.mjs`, and `scripts/screen-verdict.test.mjs` runs them on the recorded faults of the runs: at each step the WebView is under no visible status bar or navigation bar (`dumpsys window windows` against the screen tree), also with the 3-button bar upright and on its side, in the dark mode and at a cold start in it, and under the "tall" cutout; upright with the keyboard the viewport gets lower, the text field is in it and nothing covers it (`elementFromPoint`), Send is in it, and the count of the requests still shows; the rows come back when the focus leaves the field. Each step needs a visible status bar in the window dump (a new format of the dump is a failure, not a value); a navigation bar is not required, because the API 34 image shows none, also with the 3-button setting. The app must not stop by itself: before the turns and before the keyboard the room must still be on the screen, and at the end the log must have no crash and no ANR of the app, and the app process must have started only as often as the scripts started it (`crashVerdict`; review of PR #635, verify round 4, P2-A). Not verified: a real phone; Android 7 to 10 (API 24 to 29, where `WindowInsetsCompat` reads the keyboard from the size of the window) and Android 16; split screen on a device; the keyboard with the phone on its side (only the text field shows, under the line of the room, and on API 34 it is partly under the keyboard; Send needs a scroll or the keyboard must close). A change of the configuration that the manifest does not declare (the navigation mode, the font size, the display size, a new SIM and others) makes the activity again, and Tauri then loads the page again: the app shows the list of rooms, and the open room, the draft, a held send and its notice go (issue #645). The iPhone is not verified. A headless Chrome check at 360x740 with a simulated inset (top 24 px, bottom 48 px) found no control in the insets; it checks only the CSS path.
  - A notice under a sheet (issue #616): the shell has one live region (`aria-live="polite"`, `src/phone/shell/announcer.tsx`), a child of the body that `Modal` leaves out of `inert` (`OUTSIDE_INERT`). While a sheet is open, the text of each new notice of the shell and of the app goes into it; with no sheet the notice itself is read. No run with a real screen reader (TalkBack, VoiceOver) was made.
  - The box of the notices in the app holds only the kinds that the app does not show itself (`new_phone`, `not_saved`, `not_removed`, `removed`, `removal_pending` and each unknown kind). The kinds of the desktop (`approval` and the others) come only as a notification of the system.
  - Not verified on a phone: the cover, the lock screen, the busy states and the back gesture through the history entries of a page before a reload. They ran only in Vitest (jsdom) and in headless Chrome against the fake phone of `pnpm dev:phone`.
- The folder browser (section 15) on Windows: no test ran there. The check by text of network and device paths is a function of the text with tests on each system, and the hidden attribute was read in the documents only. Limits: a mapped network drive (`Z:`) and a drive of `subst` look like local paths by their text, so the core opens them when a room has its folder there or the home folder is there. A link (or junction) inside a root that points to a network path is followed when the core resolves a path through it; only the target of a link on a page is checked by its text before the core follows it, and only one step of links.
- The folder browser on macOS and Linux has the same limit for links: a link inside a root that points into `/Volumes/...` or `/net/...` (a network share or an automount) is followed, and no check by text refuses its target. Only a link that the user made inside a root does this, and the check of the real path then refuses a target outside of each root.
- The page of a folder follows each link on it when the page loads (to show only the links to folders that the browser can open). So a link on a page to a network folder that does not answer makes the page wait for its limit of 5 s and keep a place until the system call returns. On the page of the home folder, a link into Desktop, Documents or Downloads can make macOS ask at the computer when the page loads.
- **A limit of issue #599 (C1, review of PR #622):** the monotonic clock of the phone (`std::time::Instant`) stops while the phone sleeps. When the wall clock also goes back during a sleep, the life of an open change can be longer than 5 minutes by at most the length of that sleep. Before #599, each jump back of the wall clock made the life longer.
- **A limit of issue #599 (B1, review of PR #622):** with no settings file, a change of "Own relay" or "Keep the computer awake" while remote access is off stays in memory until the first "Turn on". A quit before it loses the change. The core cannot write the file earlier: the file needs the key that checks it, and the core makes the keys only at the first "Turn on".
- **Open, issue #599 (B4, review of PR #622):** a "Hide" or "Minimize" of the OS (⌘H, ⌘M, the minimize buttons) does not end a live pairing; only a close that puts the window away does. `tao` 0.38 gives no window event for a minimize or a hide (a comment in its Windows event loop says that it has no `Minimized` event), and `wry` 0.58 does not set the WebView2 controller to not visible at a minimize, so `visibilitychange` in the page is not certain on each system. The code stays on the screen until the pairing ends (5 minutes), and each pairing still needs "Allow" at the computer.
- **A decided limit (owner decision of 30 December 2026, issue #598):** the folder browser of the phone keeps hiding the folders that the OS hides. The hidden flag of macOS closes `~/Library`. So iCloud Drive (`~/Library/Mobile Documents`) and the cloud folders of File Provider (`~/Library/CloudStorage`) cannot be reached from the folder browser of the phone, also not through a link in the home folder: the check of the real path finds the hidden part. A room whose folder is there makes that folder a root, and the browser opens it. The text field of the wizard at the computer (`inspect_repo`) does not change: it takes such a path. So in `v0.2.0` the user makes a room in iCloud Drive or another cloud folder at the computer, and the phone guide (#534) says so.
- The folder browser, the check and the read are two steps. The core resolves the real path again after the read and refuses the page when it changed, but a folder that changes into a link and back during the read is not found. Only a program that can write in a root can do that, and such a program can read that folder itself.

Open, with no block for the first version: mDNS, an Android service for notifications, an export on the phone, a tablet layout, compression, a key on the phone that needs the proof of the user for each use, so that the core checks a signature and not only a confirmation (section 16.1).

## 25. What to cut first if the release must be smaller

The owner decides. Each cut is a part that a later release can add with no change of the protocol. The order is mine, from the smallest loss:

| Cut | What the user loses | What it saves | My view |
| --- | --- | --- | --- |
| The start on an emulator and a simulator in CI (keep a build only) | A break that shows only at a start (a missing permission, the worker under the strict policy) comes later, at the real-phone session | Most of `mobile.yml`, and its flaky runs | **Cut first.** The person tests a real start in P1 anyway |
| Stay awake and start at login (13.2, 13.3; keep the tray) | The user must keep the computer awake and start the app after a restart by hand | Two OS paths for three systems, and their tests | **Cut.** The tray is the part that matters |
| Notifications on the iPhone | Nothing that works well: iOS stops the app a short time after the user leaves it | One plugin path and a test on the iPhone | **Cut on the iPhone**, keep them on Android |
| The credit and the join of 6.3 (keep the bounded lanes, the resync and the interest) | On a slow link, live text can arrive in bursts, and a slow phone gets more resyncs | The `Ack` frame, the credit counter and the join, with their tests | **Cut if needed.** The byte limit of the lanes keeps the memory safe without them. Measure with `remote_slow.rs` first |
| The folder browser (offer the folders of existing rooms and a text field) | A new repository must be typed on the phone | `list_folders`, its limits and tests, one UI part | **Keep if possible.** The owner asked for the wizard on the phone, and nobody types a path on a phone. Cut only after the four above |

Do not cut: the surface test, the ledger, the bounded lanes, the panel of the OS for the pairing, the check of `remote.json`, the second question, the signals of section 9.7.


## 26. Sources (read on 29 December 2026)

- `iroh` 1.7.0: its source on crates.io (`src/endpoint/hooks.rs`, `src/protocol.rs`, `src/endpoint/connection.rs`), its changelog and its `SECURITY.md`. A relay sees the endpoint IDs, the IP addresses, the traffic flow and the ALPN.
- Relays: `docs.iroh.computer/iroh-services/relays/public`, `docs.iroh.computer/iroh-services/relays/shared`, `docs.iroh.computer/relays/rate-limiting`, `www.iroh.computer/pricing`, `www.iroh.computer/legal`.
- Multicast on iOS: `developer.apple.com/news/?id=0oi77447`.
- The free Apple account: `developer.apple.com/support/compare-memberships`.
- Android developer verification: `developer.android.com/developer-verification`, its FAQ and its guide "limited distribution".
- `vibe-code` at commit `1cf7236`: the code, `docs/agents/phone.md`, `docs/app.md` and the CI runs.
