# Engineering design: the phone app and remote access (#486)

This document fixes the contracts for the epic #486: a phone app for Android and iPhone that controls the desktop app, and the part of the desktop app that lets a phone in ("remote access"). It adds to `docs/design.md`, to the designs of M2 to M5 and to `docs/design-agent-view.md`. They stay valid where this document does not change them. Section 22 names each earlier rule that changes.

The issue drafts are in `docs/design-phone-issues.md`. The app is part of `v0.2.0`. The same release has the wider "Always allow" rule (#499) and the room switch "Full auto for every agent" (#500). Section 16.2 and 16.3 say what they mean for the phone.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns.
- Each answer with the mark "(proposed)" is a recommendation of this design. The owner can change it. Build it as written, and tell the owner before you change it. Section 23 has the decisions that only the owner can make.
- The code facts of this repository were read at `develop`, commit `68c3055`. The facts of the owner's earlier app `vibe-code` were read in its code at commit `1cf7236` and in its `docs/agents/phone.md`. The vendor facts were read on 29 December 2026 (section 25). Nothing here was run on a phone, and no relay was contacted. Section 24 lists what is not verified.

## 1. Scope

| # | Requirement | Section |
| --- | --- | --- |
| P1 | The user reads and controls the rooms from a phone: chat, the view "Agents", approvals, decisions, the members | 4, 5, 14 |
| P2 | The first version includes the settings and the New room wizard (owner, 29 December 2026) | 5, 14, 15 |
| P3 | The phone connects from any network, with no account and no server of this project | 7, 10, 18 |
| P4 | Only a phone that the user paired at the computer gets in. An agent can never pair a phone or turn on remote access | 8, 9, 19 |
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
| R9 | Pairing | Only at the computer. The core shows the question itself in a panel of the OS, not in the webview, and no command can answer it | No text in the webview and no agent has a path to the answer |
| R10 | The key of the computer | In the keychain of the OS. This is the one exception to "the app stores no credentials" (section 9.3) | A connection to a key needs a key that stays the same |
| R11 | Close of the window | While remote access is on, the app stays in the tray. While it is off, a close ends the app as today | A phone needs a running core. A user without remote access sees no change |
| R12 | Notifications | Only while the phone app is alive. No push server | A push needs a server and a paid Apple account |
| R13 | Local discovery (mDNS) | Not in `v0.2.0` | `iroh` uses raw multicast for it. An iPhone app needs a special permission from Apple for that, and it announces the computer on each network |
| R14 | Protocol version | One number. The computer accepts a range | The desktop app updates itself (#485) and the phone app does not, so two different versions are normal |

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
| V12 | The guide says that nobody learns the IP address of the computer. This is not complete: a device that dials the computer through a relay can receive its direct addresses before the app refuses it | An early filter (section 8.5) and an honest text (section 19.3) |
| V13 | The policy of the webview permits inline styles | Our strict policy on the phone too |
| V14 | Only one Android phone was used by hand. No person installed the `.ipa` on an iPhone. A change of the network, a restart and mobile data have no record | Section 21.4 makes them steps with a record |

## 4. Layout of the code

### 4.1 Three parts

```
src-tauri/
  Cargo.toml        gets [workspace] members = ["remote"]
  remote/           new crate `aichatrooms-remote`, used by the desktop app and by the phone app
    src/wire.rs       frames, limits, close codes, the version range
    src/surface.rs    the rule of each command and each event (section 5)
    src/pairing.rs    the QR text and the six digits
    src/identity.rs   the rule of a key store (load, make, never replace)
    src/client.rs     dial, retry, call, events: the phone side
    src/paired.rs     the list of computers of a phone
    src/view.rs       the types that the UI sees (ts-rs)
  src/remote/       new module of the desktop app
    mod.rs            RemoteService: start, stop, the state for the UI
    settings.rs       remote.json and its check
    identity.rs       the key store of the OS
    endpoint.rs       the iroh endpoint, the early filter
    pairing.rs        the live code, the question to the user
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

### 4.2 Rules for the new modules

- `hub/`, `supervisor/`, `drivers/`, `bus_mcp/`, `store/`, `worktree/`, `catalog/`, `export/` do not use `crate::remote` or `crate::background`. `tests/architecture.rs` checks it. `remote/` has no provider name.
- `remote/` never writes to the store and never calls the hub or the supervisor. It calls the bodies of the commands (`commands::<name>_with(&Core, …)`), as the window does. `app_info` gets such a body too.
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

The phone build exchanges four modules by name in the Vite configuration, and a test compares the list with the files:

| Module | Desktop | Phone |
| --- | --- | --- |
| `src/core/transport.ts` | `invoke(command)` | `invoke("remote_call", { command, args })` of the phone Rust, and its events |
| `src/core/platform.ts` | `form: "desktop"` | `form: "phone"`, and which actions exist |
| `src/boot.tsx` | The app | The phone screens (computers, pair, connecting, lock), then the app |
| `src/features/remote/entry.tsx` | The settings group "Remote access" | The settings group "This phone" |

`src/core/platform.ts` gives the surface to the UI: a button of a desktop-only command does not show on the phone. The table comes from Rust (a generated binding), so the UI and the bridge cannot differ.

## 5. The surface: a decision for each command and each event

### 5.1 The contract

```rust
// src-tauri/remote/src/surface.rs
pub enum Access { Phone, DesktopOnly(&'static str) }   // the text says why, for the log and the test
pub enum Effect { Read, Change }
pub enum Confirm { Never, Always, When(fn(&serde_json::Value) -> bool) }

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
pub const EVENTS: &[(&str, EventRule)] = &[/* one entry for each event */];
```

The tests that force a decision (`src-tauri/tests/remote_surface.rs`):

1. The names in `COMMANDS` equal `commands::COMMAND_NAMES`, in both directions. A new command fails the test until its author writes a rule.
2. The names in `EVENTS` equal the constants of `events.rs`, in both directions.
3. Each `Change` names an event, or says why no other screen needs it.
4. The bridge has an arm for each `Phone` command, and for no `DesktopOnly` command. The arms come from one macro list, so a missing arm does not compile.
5. A fixed list in the test names each command that a phone must never get (section 5.4). A change of the list is thus a change on purpose, in a review.

### 5.2 The commands of today (61)

"Data" in the column "Tells" is the new event of section 11.1.

**Reads (27), all allowed:** `app_info`, `describe_session`, `get_agent`, `get_agent_defaults`, `get_data_info`, `get_member_settings`, `get_notification_settings`, `get_provider_settings`, `get_repo_trust`, `get_room`, `get_room_defaults`, `get_template`, `inspect_repo`, `list_approval_rules`, `list_approvals`, `list_models`, `list_providers`, `list_rooms`, `list_sessions`, `list_templates`, `read_messages`, `read_room_events`, `read_transcript`, `read_turn`, `read_turn_row`, `room_template`, `worktree_status`.

**Changes (29), all allowed:**

| Command | Tells | Asks again on the phone (section 16) |
| --- | --- | --- |
| `add_member` | `member://changed`, `room://changed` | When the preset is Full auto |
| `answer_approval` | `approval://changed` | When the answer is "Always allow", with each choice of #499 |
| `answer_close` | `room://changed` | No |
| `compact_member` | `member://changed` | No |
| `continue_message` | `message://appended`, `room://changed` | No |
| `create_room` | `room://changed` | When an agent has Full auto, or the switch of #500 is on |
| `decide_message` | `message://appended`, `room://changed` | No |
| `delete_room` | `room://deleted` | Always |
| `delete_template` | Data (`templates`) | No (the dialog of today) |
| `delete_worktree` | Data (`worktrees`) | Always |
| `edit_member` | `member://changed` | When the preset is Full auto |
| `mark_room_read` | `room://changed` | No |
| `post_message` | `message://appended` | No |
| `remove_member` | `member://changed`, `room://changed` | No (the dialog of today) |
| `restart_member` | `member://changed` | No |
| `retry_member` | `member://changed` | No |
| `revoke_approval_rule` | Data (`approval_rules`) | No: it takes a right away |
| `save_template` | Data (`templates`) | No: `create_room` asks |
| `set_agent_defaults` | Data (`agent_defaults`) | When a preset is Full auto |
| `set_api_key_fallback` | `providers://changed`, Data (`providers`) | When it turns the key on |
| `set_moderator` | `member://changed`, `room://changed` | No: a moderator is always on Ask |
| `set_notification_settings` | Data (`notifications`) | No |
| `set_provider_settings` | `providers://changed`, Data (`providers`) | When it turns a key on |
| `set_repo_trust` | Data (`repo_trust`) | When it sets "trusted" |
| `set_room_defaults` | Data (`room_defaults`) | No |
| `set_room_state` | `room://changed` | No |
| `start_fresh` | `member://changed` | No (the dialog of today) |
| `stop_turn` | `member://changed` | No |
| `update_room` | `room://changed` | No. When #500 puts its switch here: when it turns the switch on |

The issue that writes the table checks the column "Tells" against the code of each command, and corrects this table in its PR where it is wrong.

**Only at the computer (5):**

| Command | Why |
| --- | --- |
| `choose_cli_path`, `clear_cli_path` | The first opens a file panel on the computer. The second goes with it: a phone could remove a path and not set it again |
| `export_room` | It opens a save panel on the computer. An export on the phone is out of the first version |
| `reveal_data_dir` | It opens a folder on the computer |
| `send_test_notification` | It shows a notification on the computer. The phone has its own test |

### 5.3 The events of today (10) and the new ones

| Event | Rule |
| --- | --- |
| `approval://changed`, `member://changed`, `message://appended`, `providers://changed`, `room://changed`, `room://deleted`, `room://event` | Forward |
| `member://activity` | Forward only for the room that the phone shows (section 6.3) |
| `core://resync` | Forward. The bridge also makes its own for a phone (section 6.3) |
| `core://ready` | Not sent: a phone gets its Welcome only after the core is ready |
| `data://changed` (new, section 11.1) | Forward |
| `remote://changed` (new) | Only at the computer: it holds the live pairing code |

### 5.4 New commands

| Command | Rule |
| --- | --- |
| `get_remote_access`, `set_remote_access`, `begin_pairing`, `cancel_pairing`, `revoke_phone` | Only at the computer. A phone cannot let in another phone, remove one, or change the remote settings. It can remove only itself (the frame `Unpair`) |
| `list_folders` | Allowed, a read (section 15) |
| The commands of the in-app update (#485) | Only at the computer: a check, an install and a restart. After an update, the OS can ask a question at the computer (section 9.5), and nobody is there to answer. The design of #485 names the commands; the test of section 5.1 forces the entries in the PR that merges second |
| The wide rule of #499 | No new command is expected: the choice is a part of the answer in `answer_approval` (section 16.2) |
| The switch of #500 | Allowed. The phone asks again when it turns the switch on, not when it turns it off (section 16.3). The issue #500 chooses the command |

No command answers a pairing question (section 8.2).

## 6. The bridge

### 6.1 A call

A call of a phone runs these steps, in this order:

1. The connection is of a paired phone, and that phone is still in the list.
2. The surface permits the command. Else: `invalid`, "This action works only at the computer."
3. `Confirm` is satisfied: the call has `confirmed: true`, or the rule does not ask. Arguments that the rule cannot read count as risky.
4. For a change: the ledger (section 6.4).
5. `CoreState::ready`, then the body of the command. The answer or the `CommandError` goes back unchanged.

A read ends when the connection ends. At most 32 calls of one phone run at the same time. More calls wait in the phone.

### 6.2 One order of events for all screens

`TauriSink` is behind a new `FanoutSink`. `emit` takes one lock, gives the event to the lanes of the window and to the lanes of each phone, and returns. It does no other work under the lock and never waits. So each screen sees the same order. The lock is a plain mutex with no `await` in it.

A phone that is slow, or that does not answer, never delays the window, the hub or another phone.

### 6.3 The lanes of a phone

Each phone has the two lanes of `Lanes` in `events.rs` (state: 1024 entries; activity: 256 entries), with the same rules: a full state lane becomes one `core://resync`, a full activity lane drops the oldest entry. Changes for a slow link:

- **Credit.** At most 256 KiB of events are on the way. The phone sends `Ack { seq }` after it gave an event to its UI. With no credit left, events wait in the lanes. An event that is larger than 256 KiB goes out alone.
- **Join.** Two live texts of the same turn that are next to each other in the activity lane become one before the send.
- **Interest.** The phone says which room it shows and if it is in front. It gets `member://activity` only for that room, and none in the background or while it is locked.
- **Start.** The lanes begin at the moment of the connection, before the Welcome. The Rust of the phone gives its UI one `core://resync` after each Welcome and after each unlock. The UI reads again as today, and `EventGate` applies the held events after the read result. This works also when an answer and an event arrive in another order, because they use different streams.

### 6.4 A change runs one time

- The phone makes a random `requestId` for each change.
- The computer keeps a ledger for each phone in memory: request ID, a hash of the command and the arguments, and `Running` or the answer. An entry stays for 10 minutes after its end, at most 256 for each phone. An answer over 64 KiB is kept as "done, read again".
- A change runs in its own task. A lost connection does not stop it, and a revoke does not stop it either.
- After a new connection with the same `bootId`, the phone sends each open change again with its old ID. The computer gives the kept answer, or waits for the running task. The same ID with other content is `invalid`.
- A new `bootId` means that the app restarted: the ledger is gone. The phone then never sends the change again. It says "It is not known if this action was done. Look before you try again." and the composer keeps the text. The same rule applies after 5 minutes with no connection.
- With no connection, a new action fails at once with the kind `unavailable`. The phone keeps no list of actions for later.

### 6.5 Limits of size

| Item | Limit |
| --- | --- |
| Control frame, pairing frame | 64 KiB, 4 KiB |
| Arguments of a call | 4 MiB |
| Answer of a call | 8 MiB. A larger one gives `invalid` with the text "The answer is too large for the phone." |
| One event | 1 MiB. A larger one becomes a `core://resync` |

**The transcript.** Today a page has up to 50 turns, with up to 16 KiB for each tool result, and the view reads each whole result (up to 256 KiB) by itself near the visible area. This is too much for mobile data. `read_transcript` and `read_turn` get one optional argument, `resultPreviewBytes` (at most 16 KiB, which stays the default). On the phone:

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
    Hello { protocol: u32, app_version: String, phone_name: String },
    Interest { room: Option<String>, front: bool },
    Ack { seq: u64 },
    Unpair,
}
pub enum FromComputer {
    Welcome { protocol: u32, app_version: String, computer_name: String, boot_id: String },
    Unpaired,
}
pub struct Call {
    pub command: String,
    pub args: serde_json::Value,
    pub request_id: Option<String>, // each change has one
    pub confirmed: bool,
}
pub enum Reply { Done { value: serde_json::Value }, Failed { kind: String, message: String } }
pub enum Push {
    Event { seq: u64, name: String, payload: serde_json::Value },
    Notice { seq: u64, kind: String, room_name: String, member_name: Option<String>, count: u32 },
}
```

A reader ignores a field that it does not know. A frame `type` that it does not know closes the connection with `BadFrame`. `Debug` of `Call`, `Reply` and `Push` shows the name and the size, never the content.

### 7.3 Close codes

| Code | Name | What the phone does |
| --- | --- | --- |
| 1 | `NotPaired` | Stops. "This computer removed this phone. Pair it again." |
| 2 | `Version` | Stops. Section 7.5 |
| 3 | `RemoteOff` | Stops. "Remote access is off on the computer." |
| 4 | `Replaced` | Stops. A newer connection of the same phone is open |
| 5 | `Stopping` | Tries again. "The app on the computer closed." |
| 6 | `BadFrame` | Stops, with a line in the log |

"Stops" means that the phone tries again only when the user asks, or when the app comes to the front.

### 7.4 Time limits

| Step | Limit |
| --- | --- |
| Dial with the known relay, then with the lookup | 5 s, then 20 s |
| Hello to Welcome | 10 s |
| A read with no answer | 60 s, then "try again". `list_models` and `list_sessions` keep their own limits |
| A change with no answer while the connection is alive | No limit: the phone shows that it waits |
| Connection with no traffic | A keep-alive each 5 s, the end after 20 s |
| Time between two tries | 1 s, doubled up to 30 s. A change of the network, or the app in front, tries at once |

### 7.5 The version

- `PROTOCOL` starts at 1. The computer accepts each version from `OLDEST_PROTOCOL` to `PROTOCOL`. The phone sends its number, and the Welcome says the number in use.
- A change that adds a command, an event or an optional field keeps the number. A phone does not know a new event and ignores it. An old computer answers a command that it does not know with `invalid` and "The computer needs a newer version of the app.".
- A change that removes, renames or changes something raises `PROTOCOL`. The author then says in the PR how long the old one works.
- A test keeps this true: `src-tauri/remote/surface.snapshot.json` holds the rules and a hash of each binding type that a phone command or event uses. When the code differs, the test fails until the author runs `pnpm remote:snapshot -- --compatible` or raises the number.
- When the numbers do not fit, the sentence names the side to update: "Update the phone app" or "Update AI Chatrooms on the computer". The button opens the release page, a constant of the app.
- When the computer has a newer app version than the phone, but the protocol fits, the settings of the phone show one line: "A newer phone app exists.".

## 8. Pairing

### 8.1 The steps

1. At the computer, the user opens Settings, "Remote access", turns it on, and selects "Pair a phone".
2. The core makes a random secret of 32 bytes. The page shows it as a QR code and as text to copy. It is good for 5 minutes and for one try. Only one code is alive. A close of the page, or "Cancel", ends it.
3. The phone scans the code, or the user pastes the text. The phone connects on `aichatrooms/pair/1`, sends the secret and its name, and shows six digits.
4. The computer compares the secret in constant time. Each try, right or wrong, ends the code.
5. The core shows a panel of the OS: the name that the phone gave (as quoted text, at most 40 characters, no control characters) and the same six digits. "Allow only when your phone shows the same number."
6. "Allow" writes the phone to the list, and the phone writes the computer to its list.

```
aichatrooms-pair:1?id=<public key of the computer>&s=<secret>&r=<relay URL>&n=<computer name>
six digits = first 8 bytes of SHA-256("aichatrooms-pair-code/1" | id computer | id phone | 16 random bytes of the computer) mod 1000000
```

The ID of the phone is always the key that the connection proved, never a value that the phone sent.

### 8.2 The question is not in the webview

The core opens the question with the dialog plugin, from Rust, as it opens the save panel today. The same applies to the question "Turn on remote access?". No Tauri command, no bus tool, no argument, no variable and no link can answer. The default button is "Do not allow". When the phone goes away while the panel is open, the core cannot close the panel. A late "Allow" then does nothing, and a second panel says so.

### 8.3 A lost answer, and a phone that comes back

- A phone that the list holds can pair again. After "Allow", its new entry replaces the old one. (`vibe-code` refused this, and a phone that had lost its data was stuck.)
- A new entry has the mark "not confirmed" until the first connection on `aichatrooms/remote/1`. An entry with no confirmation ends after 10 minutes. So a phone that lost the last answer leaves nothing behind.
- At most 8 phones.

### 8.4 Revoke

"Remove" next to a phone in the settings of the computer, with a dialog. The core removes the entry, writes the file, then closes the connection with `NotPaired`. No new call of the phone starts after the write. A change that already runs ends. The file keeps the keys of removed phones for 30 days, only so that the phone gets the right sentence. The user can also remove the computer in the phone: it sends `Unpair` when it has a connection. With no connection, the entry in the computer stays, and the phone says so.

### 8.5 The early filter

`iroh` starts to look for a direct path before the app sees the connection, so a device that the app refuses can already have learned the direct IP addresses of the computer. The filter of the router runs before the handshake. For a connection through a relay it drops, with no answer:

- a key that is not in the list (also not in the list of removed phones), when the protocol is `aichatrooms/remote/1`,
- each connection for `aichatrooms/pair/1` while no code is alive.

A device that connects directly already knows the address. The filter also limits the count: 4 open handshakes and 20 tries in a minute from devices that are not paired.

## 9. Settings, the key, and who can turn it on

### 9.1 The settings

```rust
pub struct RemoteAccessView {       // to the UI of the computer only
    pub state: RemoteState,         // Off, Starting, On, Failed { reason }
    pub start_at_login: bool,
    pub stay_awake: StayAwake,      // Never, WhileAgentsWork (default), WhileRemoteAccessIsOn
    pub own_relay: Option<String>,  // https URL
    pub phones: Vec<PairedPhone>,   // name, paired at, last seen, connected now, confirmed
    pub pairing: Option<LivePairing>, // the QR text, the end time, the step
}
```

They are not in the database, because remote access must know them with no core, and because the file has a check. The file is `<data dir>/remote.json` with mode 0600. The core writes a new file and then renames it.

### 9.2 The check of the file

Each program of the same OS user can write to the data directory. So a changed file must not turn on remote access or add a phone:

- The file has a counter and an HMAC-SHA-256 over all of its content. The key of the HMAC is in the keychain, next to the counter.
- A write puts counter + 1 in the file, then in the keychain. A read accepts the counter of the keychain or one more (a write that was stopped between the two steps). An older counter is a copy of an old file, and the core refuses it.
- A missing file means "off". A file that the core cannot read, or that fails the check, also means off, with the reason "The settings of remote access changed outside the app.". The core does not replace the file by itself. "Reset remote access" (with a panel of the OS) makes a new file and a new key, and each phone must pair again.

### 9.3 The exception to "the app stores no credentials"

The text for `AGENTS.md` and for PRD D3 and 12:

> The app stores no credentials, with one exception (#486): the keys of remote access. The desktop app stores its own device key and the key that checks `remote.json`. The phone app stores its own device key. They are only in the key store of the OS (the macOS Keychain, the Windows Credential Manager, the Secret Service on Linux, the Android Keystore, the iOS Keychain). The app never logs, shows or exports them and never gives them to a child process. The app never stores a login, an API key or a token of a provider.

### 9.4 The key store

- One entry for each data directory holds the device key, the HMAC key and the counter. The core makes it when the user turns on remote access for the first time, and only when the store says that no entry exists. A store that is locked or not there gives an error, never a new key.
- The read runs in a blocking task with no lock held. The state stays `Starting`, and the page says "Your computer can ask for your permission to use the key.".
- A failure that can pass (the service does not answer) is tried again up to 5 times. A refusal of the user is final until "Try again".
- Each start writes one log line with the result and no key data.
- **A debug build never uses the keychain.** It keeps the key in `.dev-data/remote-dev-key` (mode 0600). A dev build has a new signature at each build, so macOS would ask each time, and no agent of this project may touch the keychain. The release build does not contain this code. Tests use a store in memory. Only `state::start` makes the real store, and a test checks this.
- Linux with no Secret Service: remote access cannot turn on, and the page says why.

### 9.5 macOS asks again after an update

The release has an ad hoc signature, which changes with each build. macOS then treats the new version as another program: it can ask for the password at the computer before the new version reads the key. Nobody is at the computer when the user is away, and the phone cannot connect until somebody answers. The same signature problem can ask again for the access to the folders Documents or Desktop.

So an update is only possible at the computer (section 5.4), and the update page says: "After the update, your computer can ask for your password one time." A fixed certificate that the owner makes himself, with no Apple account, probably removes the question. This is not verified, and it is owner decision 4 (section 23). It belongs to the release work of #485 too.

### 9.6 What an agent can and cannot do

| Path | Answer |
| --- | --- |
| Bus tools | No tool for remote access exists. An architecture test keeps `bus_mcp/` away from `crate::remote` |
| Text in a message, a tool result, a file | The webview shows it as text. The question of a pairing is not in the webview |
| Environment, arguments, a file of the repository, a link | Not read for remote access |
| `remote.json` | Section 9.2 |
| The keychain, macOS | macOS asks the user before another program reads the entry |
| The keychain, Windows and Linux | **A limit.** Each program of the same OS user can read the entry with no question. An agent on Full auto, and a program that it starts, is such a program |
| The mouse and the keyboard of the user | **A limit.** A program that the OS permits to control the screen can do what the user does. This is so for each app |

The rule for an agent on Ask or Edit in worktree holds as far as its sandbox and the approvals hold (PRD 6.4 and 12). Issue #431 is done before the release and makes the data directory more private for the agents; this design does not depend on it.

## 10. The network

- `iroh` 1.7 (1.7.0 is of 10 December 2026; it needs Rust 1.91, we have 1.100.1). Default features off; turn on the TLS feature with the post-quantum key exchange (`tls-ring-ml-kem`) and leave out the port mapper, so that the app does not change the router of the user.
- The computer publishes its relay, and not its IP addresses, in the lookup service of `iroh`, under its public key. The phone finds the relay there when its stored one does not work.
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

### 11.2 The rules

- The last write wins, as today with one window. The core has no version check for a setting.
- A page that shows a value reads it again at its event and at `core://resync`.
- A form that the user changed keeps the text of the user. It shows "This changed on another device." with "Use the new values". A save writes only what the form writes today.
- An approval, a decision and a question of a closed room are decided one time by the core. The second screen gets the error of today and shows the result.
- `mark_room_read` is one state for all screens. A screen marks a room as read only while it is in front and unlocked.
- The draft in the composer, the selected room and the filters belong to each screen.
- A room that another screen deletes while it is open shows "This room was deleted." and goes back to the list.

These rules also apply to the desktop window alone, so issue 1.3 builds and tests them with no phone.

## 12. What the phone does with no connection

The phone shows the last state in memory with a line at the top: "No connection. Trying again…" or the sentence of the reason. Each action is off. The text of the composer stays. After an end of the app, nothing is left to show, because the phone stores no content (R2). The screenshot of the app in the app switcher is hidden while the app lock is on.

## 13. The life of the desktop app

### 13.1 Close, tray, quit

| Remote access | Close of the window | Quit |
| --- | --- | --- |
| Off | Ends the app, as today | Ends the app |
| On | Hides the window. The core, the agents and the phones go on. The first time, a panel says so and names the way to quit | Ends the app: the menu, the tray, Cmd+Q |

- While remote access is on, the app has a tray icon with "Open AI Chatrooms", the count of connected phones, and "Quit". When it turns off with a hidden window, the window opens again.
- macOS: a click on the icon in the Dock shows the window again.
- Linux: some desktops show no tray. A second start of the app shows the window of the first one (`FocusServer`, today). When the tray cannot be made, a close only minimizes the window. The packages need the library `libayatana-appindicator3`: check the dependency of the `.deb` and the content of the AppImage.
- A shutdown of the OS ends the app as today. `ends_core` stays the one place for the rule, with a test for each row of the table.
- The shutdown stops remote access first, in at most 500 ms, inside the 5 s of today.

### 13.2 Start at login

Off by default. The switch shows only while remote access is on, and it turns off with it. The app then starts with the argument `--hidden` and shows no window. The argument does nothing else: with remote access off, the window shows. Use `tauri-plugin-autostart`, with its calls from Rust only. The page shows what the OS says, not what the app wrote. For an AppImage the entry must name the AppImage file, not the mounted program.

### 13.3 Stay awake

The setting "Keep the computer awake" has three values: "While agents work" (default), "While remote access is on", "Never". It has an effect only while remote access is on. It uses the crate `keepawake` and stops only the sleep of an idle computer, never that of the screen. The page says that a laptop still sleeps when it is closed, and that a computer that sleeps cannot be reached. "Agents work" means that at least one member is in a turn, with 2 minutes after the last one.

## 14. The narrow layout

### 14.1 Rules

- The phone build sets `<html data-form="phone">`. Each rule of the narrow layout starts with this attribute, never with a width. So a change for the phone cannot change the desktop layout, and a phone on its side does not change to the desktop layout.
- No hover. Each text that is today only in a `title` needs a form for a tap. These are the known ones: the turns of the moderator, the two texts of the trust state, the Full auto warning badge, the full path of a folder, the signs at the room switch, and the count of approvals in the sidebar.
- A target for a finger is at least 44 px. Text fields have a font of at least 16 px, or iOS zooms in.
- The page respects the safe areas and the keyboard: the composer stays above the keyboard.
- The back gesture of Android closes the top dialog, then the room, then the app. One stack in `src/phone/` has the order.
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
| Approvals tray | A page. The whole input is there to read before the buttons. "Always allow" opens a sheet with the choices of the core (section 16.2), and the text "Allow once is wide on Codex" (PRD 12) |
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
}
```

- The roots are the home folder and the folders of the rooms that exist. A path outside of them is `invalid`. The core resolves the real path first, so a link does not lead out of a root.
- It gives folders only: no files, no hidden names, no sizes, no content. A folder that is a link shows only when its real path is inside a root.
- At most 500 entries, sorted by name. The read runs in a blocking task with a limit of 5 s, and at most 2 of them run at the same time. A network folder that does not answer gives a sentence.
- macOS can ask at the computer for the access to Documents, Desktop or Downloads. The phone then says "The computer asks for permission. Answer there, or choose another folder.".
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
- the delete of a room or of a worktree.

The Rust of the phone enforces it from the surface table, not the webview. The call has `confirmed: true`, and the computer refuses the call without it. This protects a phone that somebody else holds while it is open. It does not protect against a changed phone app: a paired phone has the rights of the user. A phone with no lock at all cannot do these actions, and the sentence tells why.

**App lock.** On by default: after 5 minutes in the background the app asks for the same proof. While it is locked, the Rust of the phone refuses each command and sends no content to the webview. The user can turn it off in "This phone".

### 16.2 "Always allow" (#499)

Owner decision of 29 December 2026: a rule is the first word or the first two words of a command, and the app has no list of dangerous commands. The phone has no rule engine. The core decides everything:

- The core splits the line, finds the choices and puts them into the approval: for example each `git commit` command (the proposal), each `git` command, or only this exact command. Each choice has an ID and its words. #499 owns the type. This design needs one thing from it: **the choices are data of the approval, made by the core, and not made in the UI.**
- The phone shows the same choices in the same order, with the same words and the same proposal as the tray of the desktop, because both use the same component. For Codex, it also shows the sentence that an allowed command runs with no sandbox.
- The phone sends the ID of the choice, never the text of a rule. The core takes only a choice that it offered for this approval, and makes the rule from its own data.
- When the core offers no wide choice (for example a line that it cannot split), the phone shows only what the approval has.
- After the tap, a sheet repeats the words of the rule and the name of the agent. Then comes Face ID, fingerprint or PIN. This is so for each choice, also for the exact one.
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
- `RoomSummary` says that the switch is on, so that `room://changed` brings it to the list of rooms and to the second screen.
- No bus tool can change it, also not one of the moderator.
- A template can hold the switch. The proof comes at `create_room`, not at the save of the template.

## 17. Notifications on the phone

- The computer decides about a notice with the rules of `notify/` that exist (approval needed, agent error, guardrail, API key in use, room quiet), and sends the frame `Notice` to each connected phone. The rule "no notice while the main window is in front" applies only to the computer. So the rules exist one time.
- A notice holds the room name, the agent name and the kind, as on the desktop. Never a message body, a tool input or a path.
- The phone has its own switch for each kind, with the defaults of the desktop. It shows no notice for the room that is open in front.
- **The limit, which the app says in plain words:** "You get notifications only while the app runs. iPhone stops the app a short time after you leave it. Android can stop it too." There is no push server: it needs a server of this project and, for iPhone, a paid account. A permanent service on Android is a later issue.

## 18. The relays and their terms

What the current vendor pages say (29 December 2026, section 25):

- The free public relays of the company behind `iroh` are for "development and hobby use only". They have a speed limit with no published number, no promise of service, and no separate terms. Only the newest stable release of `iroh` has official support, and the company "reserves the right to remove support for older iroh versions at any time".
- The general terms of the company allow lawful use, "as is", with no promise of an uninterrupted service.
- A paid shared relay costs 19 USD each month (100 GB, then 0.09 USD for each GB) and needs an API key. The pages do not say if such a key may be in a public app. A dedicated relay costs 199 USD more each month for each region.
- The relay program is open source, so a user can run their own.

The design (owner decision 2):

- `v0.2.0` uses the free public relays, and the page and the README say that this part is a preview with no promise.
- The setting "Own relay" takes one `https` URL. The QR code gives it to the phone. After a change of it, a paired phone still finds the new relay through the lookup. The first version has no access token for a relay.
- The state `Failed` or "No relay" is visible at the computer. Phones on the same network can go on with their direct connection.
- Keep `iroh` new: check its version for each release. A phone app that the user does not update can stop to work when the company ends the support of its version. The README says so.

## 19. Threat model

### 19.1 What we protect

The control of the agents, which run with the rights of the user. The content of the rooms and the transcripts. The keys.

### 19.2 Who is trusted, and with what

| Party | What it can do | What stops more |
| --- | --- | --- |
| The user at the computer | All | |
| A paired phone | All that section 5 allows. In effect it has the rights of the user of the computer, because it can create an agent on Full auto | The app lock, the second question (section 16), "Remove" at the computer |
| A person with a lost phone | The same, after the lock of the phone and the lock of the app | Remove the phone at the computer |
| A person who sees the QR code | One try to pair, for 5 minutes | The panel at the computer with the six digits. An unexpected question gets "Do not allow" |
| A relay, or the lookup service | It sees the public keys, the IP addresses, the times and the amounts of data, and the protocol name, so also that this is AI Chatrooms. It can stop the connection | The content is encrypted from end to end. It cannot read or change it, or act as the phone |
| A device on the internet that knows the public key | Nothing in the app. It can cost some work | The filter, the counts (section 8.5) |
| An agent | It has no path in the app: not to a pairing, not to remote access, not to the switch of #500 (section 9.6) | Section 9.6 names the two limits |
| Another program of the same OS user | On Windows and Linux it can read the key. On each OS it can read the database, as today | Not a boundary of this app (PRD 12) |

### 19.3 What we say in the UI and in the README

- "A paired phone can do almost all that you can do at this computer. Pair only your own phone."
- "The company that runs the relay can see your IP address and when you use the app, but not what you write."
- "On Windows and Linux, an agent on Full auto could read the key of remote access." This stands next to the switch on these systems.

### 19.4 Other rules

- The phone webview has the strict policy of the desktop, no plugin permission except what the phone screens use, and no remote address. It renders the text of agents with the same safe renderer.
- Logs on both sides hold no message, no arguments, no secret and no QR text, also at debug level for the last two. The phone log stays on the phone; "Copy the log" is an action of the user.
- A call from a phone writes a log line with the command name and the short key of the phone at info level for each change.
- The remote part gives the core no new `unsafe`.
- An agent for a security review reads the whole diff of the epic before the release (issue 5.1).

## 20. Builds, keys and CI

### 20.1 The apps

- Name "AI Chatrooms", identifier `dev.aichatrooms.phone`, in `mobile/src-tauri/tauri.conf.json`. The version is that of the desktop app; the version check of the release covers it.
- Android: one `.apk` for arm64, about 60 MB in `vibe-code`. Needs JDK 21 (the Gradle version there does not run on JDK 25). The key of the phone is wrapped by the Android Keystore.
- iPhone: an `.ipa` with no signature, about 7 MB in `vibe-code`. Needs the framework `SystemConfiguration`, or the link fails. The key is in the iOS Keychain, for this device only.
- `vibe-code` had to hold the crate `libc` below 0.2.190 for iOS, because of `num_threads` 0.1.7. Version 0.1.8 is there now: try without the limit first.

### 20.2 Signing

- **Android.** A new key, made by the owner on his own machine with a backup in two places (owner step P0). Do not use the key of `vibe-code`. Android refuses an update that another key signed, so a lost key means that each user must remove the app and pair again. The key goes into the secrets of the environment for releases, and only the signing step gets it. The step checks the fingerprint of the certificate against a value in the repository.
- **iPhone.** No signature. The user signs with a tool like AltStore or Sideloadly. With a free Apple ID, the app works for 7 days, then the user signs it again; an account can have 3 such apps on a device and 10 app identifiers in 7 days. The README says that the pairing should stay when the same Apple ID signs again, after the owner step proved it.
- **Android from 2027.** Google starts to require a registered developer for each app on certified phones. It started on 30 September 2026 in Brazil, Indonesia, Singapore and Thailand, and comes "in 2027 and beyond" for all countries. The vendor pages do not agree on these four countries: the FAQ says that only some stores are affected now, and the guide for small accounts says that an app that is not registered cannot be installed there. Then an app that is not registered needs a long way with a wait of 24 hours, one time for each phone. Owner decision 3.

### 20.3 Where the jobs run

A PR runs three jobs in parallel today: Linux 16 to 22 minutes, macOS 22 to 28, Windows 30 to 38 (29 December 2026). Total time is that of Windows. The rule: the mobile jobs must not make a PR slower.

| When | What | Time |
| --- | --- | --- |
| Each PR, in `check:ci` | The shared crate, the remote tests of the desktop, the UI tests of the phone layout, the phone bundle with Vite | About 2 to 4 minutes more in each job (estimate) |
| Each PR that changes `mobile/`, `src-tauri/remote/`, `src/phone/` or the lock files | One more Linux job in parallel: format, clippy and tests of the phone crate on the host | 5 to 15 minutes, below Windows |
| PRs into `main`, tags `v*`, by hand | `mobile.yml`: the build and one start on an emulator (Android) and a simulator (iPhone) with a mock computer, with a screenshot | 10 to 25 minutes in `vibe-code` |
| `release.yml` | The signed `.apk`, the unsigned `.ipa`, their hashes and the attestation, by the same path as the desktop files | About 12 minutes in parallel to the other builds |

A nightly run is not needed. Run `mobile.yml` by hand on `develop` after each issue of waves 3 and 4. The mock computer has recorded answers in the phone app, only in a debug build with a feature. So a start in CI contacts no relay.

## 21. Tests

### 21.1 With no phone and no network, in CI

| Test | Proves |
| --- | --- |
| `remote_surface.rs` | Section 5.1, and the snapshot of section 7.5 |
| `remote_loopback.rs` | The real client and the real bridge in one process over 127.0.0.1, with no relay and no lookup, a core with `FakeDriver`: pair, connect, post, read, an approval, a revoke |
| `remote_order.rs` | Two phones and the window see the same order of state events under load. A property test |
| `remote_slow.rs` | A link with a delay and a limit (a small proxy in the test): the lanes stay bounded, a large answer does not hold up an event, the window and the hub do not wait. It prints the bytes of the open of a room |
| `remote_ledger.rs` | A break at each point of a change: it runs one time. A new `bootId`: it is not sent again |
| `remote_pairing.rs` | Each step, each wrong order, each time limit, two phones at the same time, the lost last answer |
| `remote_settings.rs` | A changed file, an old copy, a stop between the two writes, a locked store: remote access stays off, and the file stays |
| `remote_off.rs` | Off: no endpoint and no socket. No variable, no argument and no file of a repository turns it on |
| `architecture.rs`, `tauri_hardening.rs` | Section 4.2; no new permission of the main window; the policy of the phone |
| Frontend | The approval shows the choices of the core with the same words in both forms, and sends only an ID; a room with the switch of #500 shows "Full auto" at each place of section 16.3. Each screen of section 14.2 with the fake core in the phone form; no text only on hover; two screens (section 11.2) |

No test in CI contacts a relay or the lookup service. The endpoint of a test has no relay and no lookup, and a test checks that the default of tests is so.

### 21.2 In a browser

`pnpm dev:phone` runs the phone UI with the fake core in a browser window of the size of a phone. It needs no emulator and no Tauri. The agents use it for the layout.

### 21.3 Emulator and simulator

Section 20.3. They prove that the app starts, that the web worker of the renderer runs under the strict policy, and that a room draws.

### 21.4 What a person must test on real phones

One session with an Android phone and an iPhone before the release (owner step P1). Each step gets a result in `docs/phone.md`: passed, failed or not done.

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
11. Update the desktop app on macOS: see which questions macOS asks.
12. The question of the Windows firewall, and the question of macOS for the local network.
13. After 7 days: sign the `.ipa` again. The pairing must stay.

Step 13 needs a week, so start with the iPhone. The release does not wait for step 13; the README says "not verified" until it is done.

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

The PR of this design changes the PRD (sections 1, 2, 5, 11, 12, 13 and 14). `AGENTS.md` changes with the first code issue, because it describes the state of the code.

## 23. Decisions that only the owner can make

| # | Question | Recommendation |
| --- | --- | --- |
| 1 | While remote access is on, does a close of the window keep the app running in the tray? | **Yes.** Else the phone loses the computer with each close. With remote access off, nothing changes |
| 2 | Which relay do we use? Free public ones (hobby use, no promise), a paid one for 19 USD each month, or one of your own | **The free ones for `v0.2.0`**, called a preview in the README, with a setting for an own relay. Look again when more people use it |
| 3 | Do you register the Android app with Google? Full account: 25 USD one time and an identity check. Free account: at most 50 phones | **Not for `v0.2.0`. Decide in the first half of 2027**, before it applies everywhere. Until then the `.apk` installs as today, perhaps not in the four countries of section 20.2 |
| 4 | Do you make one fixed certificate for the macOS app, with no Apple account, and use it for each release? | **Yes, when a small test shows that it stops the question after each update.** The test and the certificate belong to the update work (#485). Make the certificate before the first release with remote access |
| 5 | Pair, remove and change remote access only at the computer? | **Yes.** It makes the promise about agents simple, and it removes much code |
| 6 | On the phone, a tap to load a long tool result, in place of the automatic load of the desktop? | **Yes**, because of mobile data |

You also make the Android signing key and keep two backups (owner step P0).

## 24. Not verified, and open

Not verified:

- Each behaviour on a real phone, on mobile data and through a relay. No relay was contacted for this design.
- The build of `iroh` 1.7 with Tauri 2.13 for Android and iOS. `vibe-code` used `iroh` 1.3.
- The questions of the macOS keychain after an update, and that a certificate made by the owner removes them.
- That the default button of the dialog plugin can be "Do not allow" on each OS, and how the panel looks with a hidden window.
- That the tray works in the AppImage and on desktops with no tray area.
- The web worker of the Markdown renderer in the Android webview under the strict policy.
- That iOS keeps the key when the same free Apple ID signs the app again.
- The speed limit of the public relays. The vendor gives no number.
- If a direct install of the `.apk` works today in the four countries of section 20.2.
- The version 0.1.8 of `num_threads` on iOS (section 20.1).
- The names of the update commands, and the types of #499 and #500: their designs were not written yet. Section 16 says what this design needs from the last two.
- The times of section 20.3 for this repository: they come from `vibe-code`.

Open, with no block for the first version: mDNS, an Android service for notifications, an export on the phone, a tablet layout, compression.

## 25. Sources (read on 29 December 2026)

- `iroh` 1.7.0: its source on crates.io, its changelog and its `SECURITY.md`. A relay sees the endpoint IDs, the IP addresses, the traffic flow and the ALPN.
- Relays: `docs.iroh.computer/iroh-services/relays/public`, `docs.iroh.computer/iroh-services/relays/shared`, `docs.iroh.computer/relays/rate-limiting`, `www.iroh.computer/pricing`, `www.iroh.computer/legal`.
- Multicast on iOS: `developer.apple.com/news/?id=0oi77447`.
- The free Apple account: `developer.apple.com/support/compare-memberships`.
- Android developer verification: `developer.android.com/developer-verification`, its FAQ and its guide "limited distribution".
- `vibe-code` at commit `1cf7236`: the code, `docs/agents/phone.md`, `docs/app.md` and the CI runs.
