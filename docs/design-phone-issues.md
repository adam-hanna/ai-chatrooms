# Phone app issue drafts

These are the drafts of the issues of `docs/design-phone.md` (epic #486): 17 issues for agents, one spike (S0) and two owner steps (P0, P1). They are not on GitHub. The orchestrator opens them after the owner answered section 23 of the design. The rules of `AGENTS.md` and of the coder base apply to each one.

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own. For a part that comes from `vibe-code`, read the named file at commit `1cf7236` and section 3 of the design with its list of faults.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. After wave 0, a change of the shared glue (`src-tauri/remote/src/{wire.rs,surface.rs,view.rs}`, `events.rs`, `command_list.rs`, `commands.rs`, `state.rs`, `lib.rs`, `src/core/**`, `src/state/**`, `package.json`, `vite.config.ts`) waits for the orchestrator, except where an issue owns the file.
- A contract change goes into `docs/design-phone.md` in the same PR.
- **No test and no run contacts a public relay, the lookup service or another computer.** An endpoint in a test uses 127.0.0.1 only, with no relay and no lookup. There are two exceptions, and each starts its own relay server inside the test process, on 127.0.0.1: the spike S0 (`spikes/remote-filter/`), and the test `src-tauri/tests/remote_relay_filter.rs` of issue 1.1 (design 21.1). Only the owner steps use a real network.
- Never read or write the keychain of the machine. Tests use the store in memory, and a debug build uses its file. Never read or write the real data directory.
- No real key, pairing code or endpoint ID in the repository, in a log of a test, in a screenshot or in a PR.
- No provider name in `src-tauri/remote/`, `src-tauri/src/remote/`, `src-tauri/src/background/`, `src/phone/`, `src/features/`, `src/state/`.
- A layout rule for the phone goes into a new file `<name>.phone.css` next to the CSS of the feature, and starts with `[data-form="phone"]`. The tests of the desktop layout stay as they are.
- The PR says `Closes #N`, `Part of #486`, and cites the PRD and design sections.
- At most three agents work at the same time. Do not start an issue of the next step before the issues in its "Depends on" are merged.

---

## Order

| Step | At the same time | Then |
| --- | --- | --- |
| 1 | 0.1 | |
| 2 | 0.2, 0.3, S0 | |
| 3 | 1.1, 1.2, 1.3 | |
| 4 | 2.1, 2.2, 2.3 | P0 (owner) can run at any time from here |
| 5 | 3.1, 3.2, 3.3 | |
| 6 | 4.1, 4.2, 4.3 | |
| 7 | 5.1, 5.2 | P1 (owner) with the build of 4.2 and the fixes of 5.1 |

The longest chain is 0.1, 0.2, 1.1, 2.1, 3.1, 4.1, 5.1. Issue 1.1 also waits for S0. When a place is free early, 3.2 can start in step 4: it needs only 0.3, 1.3, #499 and #500.

Two files have two owners at the same time. In step 2, 0.2 edits the types and the lists of `src/core/{commands,events}.ts`, and 0.3 only the import and the call. `src-tauri/Cargo.lock` changes in 1.1 and 1.2, and in 2.3: the PR that merges second makes the file again from its merge.

The update work (#485, PR #501) has its own wave 0: its issue U1 owns `src-tauri/Cargo.toml`, `Cargo.lock`, `tauri.conf.json`, `lib.rs`, `model/**`, `src/bindings/**`, `command_list.rs`, `commands.rs`, `events.rs`, `src/core/**` and `src/state/**`. These are also the glue files of 0.1, 0.2 and 0.3 here. So U1 and the wave 0 here do not run at the same time: the orchestrator merges U1 first (it is smaller), then starts 0.1. Its later issues edit `state.rs`, `release.yml` and the settings page too. #499 edits the approvals tray and `answer_approval`. #500 edits the room settings, the wizard, the agent form and the badges. Merge #499 and #500 before step 5: 3.2 and 3.3 give their UI the narrow layout, and protocol number 1 then has their types from the start. #500 and 1.3 share `src/features/roomSettings/**`, so do not run them at the same time. The orchestrator orders the other PRs that touch the same file. Design section 16.2 and 16.3 say what the phone needs from the two issues: tell it to their agents.

---

## Wave 0

### 0.1 The shared crate, the surface and the wire types

- **Goal.** The new crate `aichatrooms-remote` with the frames and the rule for each command and event, and the tests that force a decision. No network code.
- **Read first.** design-phone 4.1, 4.2, 5, 7, 9.3, 16.
- **Contract.**
  - `src-tauri/Cargo.toml`: the workspace with the member `remote`. The scripts `test:rust`, `lint:rust`, `fmt:rust`, `fmt:rust:check`, `bindings` and `build:rust` include it. Check that `pnpm test:rust --test <name>` and the feature `no-login-shell` still work.
  - `remote/src/wire.rs`: each type of design 7.2, the close codes, the limits of 6.5 and 7.1, the framing, the version range, `Debug` with no content. All **for real**, with tests for a length that is too large, a cut frame and an unknown type.
  - `remote/src/surface.rs`: each type and each entry of design 5, with the functions of `Confirm` (a PR of #499 or #500 that merges later changes its own entry). Check the column "Tells" against the code and correct the table of the design. The entries of the new commands come with 0.2.
  - `remote/src/pairing.rs`: the QR text (write, read), the six digits, the pairing key and the clean-up of a phone name (design 8.1), with fixed test values. The pairing key is one function (HKDF-SHA256 of the 32 decoded bytes of the secret, no salt, info `aichatrooms-pair-key/1`, 32 bytes, then `iroh::SecretKey::from_bytes`) with the test vector of design 8.1; the read of the QR text refuses a secret that is not exactly 32 bytes. Issues 1.1 and 1.2 use this function and write no second one.
  - `remote/src/identity.rs`: the trait of a key store and the rule "make only when the store says none, never replace a key that cannot be read", with a store in memory for tests. 1.1 and 1.2 both use it.
  - `remote/src/view.rs`: the types for the UI (`RemoteAccessView`, `PairedPhone`, `LivePairing`, `StayAwake`, `RemoteState`, `LinkState`, `Reason`, the surface as a list for the UI), with ts-rs.
  - `src-tauri/tests/remote_surface.rs`: the five tests of 5.1 and the snapshot of 7.5; the script `remote:snapshot`.
  - `tests/architecture.rs`: the rules of 4.2. `src/core/bindings.test.ts`: the types of both crates.
  - `AGENTS.md`: the exception text of 9.3 (only after decision 4), a row for this design in the table, the new folders in the layout, the rule for a new command (write its entry in the surface).
- **Owns.** `src-tauri/remote/**`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `package.json` (scripts), `scripts/{bindings,test-rust,check}.mjs`, `scripts/remote-snapshot.mjs`, `src-tauri/tests/{remote_surface.rs,architecture.rs}`, `src/core/bindings.test.ts`, `src/bindings/**`, `AGENTS.md`.
- **Acceptance.** `pnpm check` and CI pass on the three systems. A command that is added to `command_list.rs` with no entry fails the test with a text that names the file to edit.
- **Depends on.** The answers of the owner to decisions 4 (the exception to "the app stores no credentials") and 5 (section 23), and the merge of updater issue U1. **Size M, high risk. Live: no.**

### S0 Spike: who learns the IP addresses of the computer

- **Goal.** Decide design 8.5: does `RouterBuilder::incoming_filter` of `iroh` 1.7 ignore a device on a relay path before that device gets a direct address of the computer?
- **Read first.** design-phone 8.5, 10; the `iroh` 1.7.0 source (`src/protocol.rs`, `src/endpoint/hooks.rs`, `src/endpoint/connection.rs`, `src/socket/remote_map/`).
- **Build.** A throwaway program in `spikes/remote-filter/` with its own lock file: a local relay server (the server of `iroh-relay`) and two endpoints in one process, all on 127.0.0.1, with no lookup service. Endpoint A has a filter that ignores B on the relay path. Record what B receives: each address that B learns about A, from all sources that `iroh` gives (path events, the remote state). Repeat with a filter that accepts, as a control, and with the check in `after_handshake`.
- **Owns.** `spikes/remote-filter/**`, `spikes/README.md` (one section), `docs/design-phone.md` (section 8.5: the result, and which branch holds).
- **Acceptance.** The control shows that B learns the addresses of A when it is accepted (else the test does not prove anything). The result names the `iroh` version and the cases. No public relay, no lookup service, no other machine.
- **Depends on.** Nothing. **Size S. Live: no.**

### 0.2 The contracts in the core: events, commands, the fan-out point, stubs

- **Goal.** Each hook in the core that the later issues fill, so that they do not edit the same files.
- **Read first.** design-phone 4.2, 5.4, 6.2, 6.5, 9.1, 11.1, 13.1, 15.
- **Contract.**
  - `events.rs`: `data://changed` and `remote://changed`; `FanoutSink` with one target (the window) **for real**, with a hook to add and remove a target under the lock.
  - Each command that changes a part of 11.1 sends `data://changed` after its write, **for real**. `Core` gets the way to send it.
  - `app_info_with(&Core)`, and the removal of `app_info` from `BODY_COMES_LATER` in `tests/remote_surface.rs` (the test fails until then). The optional argument `resultPreviewBytes` of `read_transcript` and `read_turn`, **for real**, with the default of today.
  - In `remote/src/surface.rs`: `data://changed` in `EVENTS`, and in `tells` of each command of section 11.1 in place of the text `DATA_EVENT_IN_0_2` (issue 0.1 left it there; design 5.2). Then `pnpm remote:snapshot -- --compatible`.
  - The commands `get_remote_access`, `set_remote_access`, `begin_pairing`, `cancel_pairing`, `revoke_phone` and `list_folders` as stubs (`NotImplemented`), with their entries in the surface and in `src/core/commands.ts`.
  - `state.rs`: the start of `RemoteService` after the core is ready and its stop first in the shutdown (a stub); the read of `remote.json` before the core is known is a call of `remote::settings`. `lib.rs`: the calls into `background::on_close`, `on_reopen`, `on_setup` (stubs that keep the behaviour of today). `notify/`: the hook that gives each notice also to the phones, before the rule about the window in front.
- **Owns.** `src-tauri/src/{events.rs,state.rs,lib.rs,command_list.rs,commands.rs}`, `src-tauri/src/commands/**`, `src-tauri/src/notify/**` (the hook), `src-tauri/src/remote/mod.rs`, `src-tauri/src/background/mod.rs`, `src-tauri/remote/src/surface.rs` (the new entries), `src-tauri/remote/surface.snapshot.txt`, `src-tauri/tests/remote_surface.rs` (the list `BODY_COMES_LATER`), `src-tauri/Cargo.toml` and `Cargo.lock` (only the line `aichatrooms-remote = { path = "remote" }` in `[dependencies]`: issue 0.1 has it only in `[dev-dependencies]`, because cargo warns about a dependency that the app does not use yet), `src/core/{commands,events}.ts`, `src/bindings/**`, `src-tauri/tests/ipc.rs`.
- **Acceptance.** Each test of today passes with no change of its assertions, except the lists of commands and events. A test for each part of `DataPart`: the write of its command sends the event, and a write that fails sends none. The window gets the events in the order of today.
- **Depends on.** 0.1. **Size M, high risk. Live: no.**

### 0.3 The UI seam and the phone build in a browser

- **Goal.** One UI, two builds. The phone form runs in a browser with the fake core.
- **Read first.** design-phone 4.3, 14.1, 21.2.
- **Contract.** `src/core/transport.ts` (the only file of the desktop build that imports `@tauri-apps/api`), `src/core/platform.ts`, `src/boot.tsx`, `src/features/remote/entry.tsx` (empty), their phone files in `src/phone/`, the list of exchanged modules in the Vite configuration, the scripts `dev:phone` and `build:phone`. `data-form` on `<html>`. A test compares the list with the files, and a test fails for an import of Tauri in another file. A test fails for a rule in a `*.phone.css` that does not start with `[data-form="phone"]`. Move `fakeCore.ts` data so that `dev:phone` can use it, and keep it out of the desktop bundle.
- **Owns.** `src/core/{transport,platform}.ts`, `src/core/commands.ts` and `src/core/events.ts` (the import and the call only), `src/features/agentView/api.ts`, `src/main.tsx`, `src/boot.tsx`, `src/phone/**`, `src/features/remote/entry.tsx`, `vite.config.ts`, `tsconfig*.json`, `package.json` (scripts), `src/state/fakeCore.ts`.
- **The surface table.** `src/core/platform.ts` imports `src/bindings/RemoteSurface.json`, which `pnpm bindings` writes from the Rust table (design 4.3, issue 0.1). Turn on `resolveJsonModule` in `tsconfig*.json` for it.
- **Do not touch.** The types and the lists in `src/core/{commands,events}.ts`: 0.2 owns them.
- **Acceptance.** `pnpm check`, `pnpm bundle`. The desktop bundle holds no code of `src/phone/` (a test reads the output). `pnpm dev:phone` shows a room with recorded data.
- **Depends on.** 0.1. **Size M. Live: no.**

---

## Wave 1

### 1.1 The desktop side: endpoint, key, settings file, pairing

- **Goal.** The desktop app can turn on remote access, show a code, ask the user and keep a list of phones. No calls yet: a paired phone gets its Welcome.
- **Read first.** design-phone 7.1 to 7.4, 8, 9, 10, 19; `vibe-code` `src-tauri/src/remote/{endpoint,handshake,identity,pairing,settings,store}.rs`.
- **Build.** `remote/{settings,identity,endpoint,pairing,notices}.rs` and the state machine of `remote/mod.rs`; the bodies of the five commands; the two questions of the OS (8.2) behind a trait with a stand-in for tests; the filter and the counts by the rules of design 8.5 (S0 decided for the filter), in an own accept loop on `Endpoint::accept()` in place of `Router`, which sets the ALPN list of the endpoint itself: the filter is only an early refusal, and each connection is allowed only by `Connection::remote_id()` (the key that the handshake proved), also when the filter accepted it; the pairing key (from `remote/src/pairing.rs` of 0.1) is the only unknown key that the filter accepts, in the pairing window of design 8.1 step 4 (from the start of the code until the panel is answered, the page closes or the 5 minutes end); the handler of `aichatrooms/pair/1` accepts a session only when `remote_id()` is the pairing key of the current pairing window, and refuses a device key equal to the pairing key or to the key of the computer; later sessions in the pairing window get "already used"; `Retry` for a connection with no relay whose address is not validated; a `_` arm ignores `IncomingAddr::Custom` and each later kind; the counts of 8.5 (a slot of a stranger ends at the key check or after 10 s; 20 tries in a minute and 4 slots for strangers; a connection whose key check proves a key in the list moves to a slot of that key; at most 2 slots for each key in the list, for handshakes and the session together; 5 tries in a minute for each validated source address in a table of at most 256 entries); the secret, the pairing key and its public key in memory only, never in `remote.json`, the key store or a log; the two key store entries behind the trait of 0.1, the file store of a debug build; `remote-seen.json`; the desktop notifications and the log lines of 9.7; `TurnOff` and `RemovePhone` from a phone (8.4). `iroh` with the features of section 10; `iroh-relay` (feature `server`) and the `iroh` feature `unstable-custom-transports` as dev-dependencies only, for `remote_relay_filter.rs`.
- **Owns.** `src-tauri/src/remote/{mod,settings,identity,endpoint,pairing,notices}.rs`, `src-tauri/src/commands/remote.rs`, `src-tauri/Cargo.toml` and `Cargo.lock` (the new crates of the desktop, and the two dev-dependencies of `remote_relay_filter.rs`), `src-tauri/tests/{remote_pairing,remote_settings,remote_off,remote_relay_filter}.rs`.
- **Acceptance.** The tests of design 21.1 with these names pass, also `remote_relay_filter.rs` (the one test with a local relay on 127.0.0.1, by the exception of the common rules): an unknown key gets no answer outside and inside a pairing window; the pairing key passes only in its pairing window, and a pairing session whose handshake proves another key is refused; a connection that the filter accepted by a key in the list, whose handshake proves another key, is refused (the case `relay-lies` of the spike); a device key equal to the pairing key or to the key of the computer is refused; a stalled handshake frees its slot after 10 s; four paired phones in sessions with no relay leave the slots of strangers free, so a pairing still works. No file, key store entry or log line holds the secret or the pairing key. Each failure of 9.2 and 9.4 gives its state and its text, and leaves the file as it was. The release build has no file store for the key (a test with `cfg`). `pnpm bundle` passes, and the PR names the change of the size and of the build time.
- **Out of scope.** The bridge (2.1), the page (2.2).
- **Depends on.** 0.2, S0. **Size L, high risk. Live: no.**

### 1.2 The client that the phone uses

- **Goal.** The phone side of the protocol as a library with no Tauri: dial, retry, call, events, pairing, the list of computers.
- **Read first.** design-phone 6.3, 6.4, 7, 8; `vibe-code` `remote/src/{client,paired,control}.rs`, `mobile/src-tauri/src/{link,pairing}.rs`.
- **Build.** `remote/src/{client,paired}.rs` and the phone part of the pairing, with the sentence for the device that loses the race (design 8.1; it is best effort, because two devices with the pairing key share one key at the relay). The phone refuses a QR text whose secret is not exactly 32 bytes, and derives the pairing key with the function of `remote/src/pairing.rs` (issue 0.1; design 8.1, with its test vector). It connects for `aichatrooms/pair/1` with the pairing key, on an endpoint only for the pairing, with no publisher, that closes after the session, and sends the public key of its lasting device key in the session. It makes its device key separately, never sends the pairing key as its device key, and never stores the pairing key, the secret or the public pairing key. Its first connection on `aichatrooms/remote/1` uses the device key and so confirms the entry (design 8.3). The phone endpoint has no publisher (design 10). A trait for the connection, so that the tests of the retry need no network. The open changes and their second send with the same ID; the rule for a new `bootId`. The clock is an argument.
- **Owns.** `src-tauri/remote/src/{client,paired,lib}.rs`, `src-tauri/remote/Cargo.toml`, `src-tauri/remote/tests/**`, `src-tauri/Cargo.lock` (the crate).
- **Acceptance.** Tests with a stand-in computer: each close code gives the right reason and the right "stop" or "try again"; the waits of 7.4; a change that was open at a break; a new `bootId`; a pairing with a lost last answer; a pairing uses the pairing key of the test vector of design 8.1 and a device key that is not the pairing key; a QR text with a secret that is not 32 bytes is refused; after a pairing, no stored file of the phone holds the secret or the pairing key, and the pairing endpoint is closed. No task and no connection is left after a stop.
- **Depends on.** 0.1 (0.2 only for the merge order). **Size L. Live: no.**

### 1.3 Two screens that change the same thing

- **Goal.** The desktop UI follows each change that it did not make itself.
- **Read first.** design-phone 11; `src/state/controller.ts`, `gate.ts`.
- **Build.** `data://changed` in the controller and in each page that shows such a part. The line "This changed while this form was open." (the text of the review of PR #583; it was "This changed on another device.") in the forms that have an edit. The deleted room. `mark_room_read` only with focus and an input in the last 2 minutes (design 11.2). The pages of today read again at `core://resync` only while they show; the same rule applies here.
  - **The compare of the preset (design 11.2), in the core and in the UI.** `expectedPreset` for `edit_member` and `set_agent_defaults` (also for each role), the new `ErrorKind::Conflict`, and the forms send the preset that they loaded. Agree with the agent of #500 that its switch has the same rule.
- **Owns.** `src/state/**` (not `fakeCore.ts` data), `src/features/{settings,templates,trust}/**`, `src/features/roomSettings/**` (not `Modal.tsx`), `src/features/agentForm/RulesList.tsx`, `src/features/members/{EditAgent.tsx,useWorktreeStatus.ts}`, `src-tauri/src/commands/{members,settings}.rs` (the compare), `src-tauri/src/error.rs` (the new kind), `src/core/errors.ts`, `src/bindings/**`.
- **Acceptance.** Tests with two stores on one fake core: each part of `DataPart`; a form with an edit keeps its text; an approval that the other screen answered goes away and the late answer shows the text of today. Core tests: a stale `edit_member` and a stale `set_agent_defaults` with Full auto write nothing and give `conflict`, also from one window alone; a save with the current preset works as today.
- **Depends on.** 0.2, 0.3. **Size M. Live: no.**

---

## Wave 2

### 2.1 The bridge: calls, the ledger, the event lanes

- **Goal.** A paired phone can call each permitted command and gets each event in order.
- **Read first.** design-phone 5, 6, 7, 11, 17.
- **Build.** `remote/bridge.rs` with one macro list for the arms, the check of the surface and of the `Confirmation` (request ID, command, hash of the arguments; design 16.1), the ledger with its byte limit, the limit of 33 bidirectional streams, the limits of size; `remote/phones.rs` with the lanes and their byte limit of 8 MiB, the credit, the interest, the join of live texts, the notices (also "a new phone connected", design 9.7); the close with the reason "update" before a restart (design 9.5); the second kind of target in `FanoutSink`; the revoke and the replace of a connection; the log line for each change.
- **Owns.** `src-tauri/src/remote/{bridge,phones}.rs`, `src-tauri/src/remote/{mod,endpoint}.rs` (the start of the bridge), `src-tauri/src/events.rs` (the lanes and the fan-out), `src-tauri/src/state.rs` (the hooks of 0.2), `src-tauri/tests/{remote_loopback,remote_order,remote_slow,remote_ledger}.rs`.
- **Acceptance.** The four test files pass (design 21.1). A `Call` that does not send a required key of the `command.<name>.args` line of its command is refused with `invalid`, and a `Call` with no optional key runs (design 6.1, step 5; #587). `remote_slow` prints the bytes of the open of a room with 50 messages and 5 turns; the PR has the number. A phone that never sends an `Ack` does not grow the memory and does not delay the window. No task is left after the end of the core, inside the time limit of today. The computer never ends a call stream with no `Reply`, also not by a reset or a drop; at a quit it closes the connection (`RemoteOff` or `Stopping`) before its call tasks end (design 7.4; a test of each).
- **Depends on.** 1.1, 1.2. **Size L, high risk. Live: no.**

### 2.2 The settings group "Remote access" on the desktop

- **Goal.** The user turns remote access on, pairs a phone and removes one.
- **Read first.** design-phone 8, 9.1, 9.4, 10, 13, 18, 19.3.
- **Build.** The group in `src/features/remote/`: the switch with its state and the reason of a failure, the QR code (drawn as SVG with no inline style) with "Show as text" and no Copy button, and the time left, the list of phones, start at login, stay awake, own relay, "Reset remote access". The texts of 19.3 and 18 next to the switch; on Windows and Linux the text of 19.3 for these systems, also in the question "Turn on remote access?" (remote access ships on all three systems: owner decision of 29 December 2026).
- **Owns.** `src/features/remote/**`, `src/features/settings/SettingsPage.tsx` (the one entry).
- **Acceptance.** Each state of `RemoteAccessView` has a test. The code goes away at a close of the page, and `cancel_pairing` runs. `pnpm bundle`: the QR code shows under the strict policy.
- **Depends on.** 0.3, 1.1, 1.3. **Size M. Live: no.**

### 2.3 Tray, close, start at login, stay awake

- **Goal.** The app stays reachable with no open window while remote access is on.
- **Read first.** design-phone 13; PRD 5, "Linux"; `vibe-code` `src-tauri/src/{autostart,awake}.rs`.
- **Build.** `background/{tray,close,autostart,awake}.rs`, each with a pure rule and a thin call to the OS behind a trait. The argument `--hidden`, and the window shows when a start fails. "Quit" while agents work asks first. The main window gets no new permission: `tests/tauri_hardening.rs` must pass with no change. The tray library in the `.deb` and in the AppImage, with a check in the smoke scripts of the release.
- **Owns.** `src-tauri/src/background/**`, `src-tauri/src/lib.rs`, `src-tauri/src/instance.rs` (only when the second start needs it), `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `Cargo.lock` (the features and the crates), `src-tauri/icons/**` (the tray icon), `scripts/release-linux.mjs`, `scripts/release-smoke-linux*.mjs`, `docs/windows.md` (what is not verified).
- **Acceptance.** A test for each row of the table of 13.1, for "agents work", and for the argument. No test writes a login entry of the machine. By hand on macOS in a dev build: hide, show from the Dock, quit from the tray; the PR says what was seen. `pnpm bundle`.
- **Depends on.** 1.1. **Size M. Live: no.**

---

## Wave 3

### 3.1 The phone app in Rust

- **Goal.** The Tauri mobile app: the link, the key, the lock, the second question, the notices, the mock computer.
- **Read first.** design-phone 4.1, 7, 9.3, 12, 16, 17, 19.4, 20.1; `vibe-code` `mobile/src-tauri/**`.
- **Build.** `mobile/src-tauri` with its own lock file, the icons, the strict policy, the Android and iOS projects, the plugins (barcode, biometric, notification) with no permission for the webview. `remote_call` checks the lock and the surface, writes the text of the OS prompt and makes the `Confirmation` (design 16.1). The app lock goes off only with the proof. No backup of the key and the list (design 20.1), and "Start again on this phone". Notices with no names on the lock screen by default (design 17). One `core://resync` after each Welcome and each unlock. The commands of the phone screens (computers, pair, remove, lock, this phone, the log). The feature `mock-computer`, only in a debug build. The host tests of the crate.
- **Owns.** `mobile/**` (not `mobile/scripts/`), `package.json` (the scripts `phone:*`), `.gitignore`, `src-tauri/tests/tauri_hardening.rs` (the checks of the phone policy and permissions).
- **Acceptance.** `pnpm phone:test` on the host passes. A command while the app is locked, and a risky command with no proof, do not leave the phone (tests). No room content is on the disk of the phone (a test of the files that the crate writes). When the machine has the Android or iOS tools, build once with the mock computer and put the result in the PR; else say that 4.2 does it first.
- **Depends on.** 1.2, 2.1, 0.3. **Size L, high risk. Live: no.**

### 3.2 The narrow layout A: rooms, chat, agents, approvals

- **Goal.** The daily work on a phone.
- **Read first.** design-phone 6.5, 14, 16; `docs/design-agent-view.md` 3 and 4.
- **Build.** The app shell with one page at a time and the back stack, the list of rooms, the room page with Chat, Agents and Members, the timeline, the composer, the view "Agents" with 5 turns and "Show all", the approvals page with the choices of the core for "Always allow" (design 16.2; no rule logic in the UI). "Full auto" in the list of rooms and in the header of the room (design 16.3). A tap form for each hover text in these features.
- **Owns.** `src/App.tsx`, `src/App.phone.css`, `src/phone/nav.ts`, `src/features/{sidebar,room,timeline,composer,agentView,approvals,markdown}/**`, `src/features/roomSettings/Modal.tsx` (the sheet form of the shared dialog; 3.3 uses it).
- **Acceptance.** A test for each screen of 14.2 in the phone form. The desktop tests pass with no change. Screenshots from `pnpm dev:phone` at 360 × 740 and 430 × 930, upright and on the side, in the PR.
- **Depends on.** 0.3, 1.3, #499, and #500 for the sign in the header. **Size L. Live: no.**

### 3.3 The narrow layout B: wizard with folder browser, forms, members, settings

- **Goal.** Create a room, change an agent and change the settings on a phone.
- **Read first.** design-phone 14, 15, 16.3, 5.4.
- **Build.** The body of `list_folders` with its tests (a link out of a root, a hidden name, 501 folders, a read that hangs). The browser in the wizard. The wizard, the agent forms, the members list and the card, the room settings, the templates, the trust dialog, the dialogs as sheets, the settings pages. The switch "Full auto for every agent" in the room settings and in the wizard, and the line in the form for a new agent (design 16.3). Actions that work only at the computer do not show.
- **Owns.** `src-tauri/src/commands/folders.rs`, `src-tauri/tests/folders.rs`, `src/features/{wizard,agentForm,members,templates,trust,settings}/**`, `src/features/roomSettings/**` (not `Modal.tsx`, which 3.2 owns).
- **Acceptance.** As 3.2, for its screens. Each step of the wizard works with the keyboard of the phone open (a test of the scroll into view, and P1).
- **Depends on.** 0.3, 1.3, 2.2 (the settings page), #500. Start it when 3.2 has merged `Modal.tsx`, or agree its sheet form with 3.2 first. **Size L. Live: no.**

---

## Wave 4

### 4.1 The screens that only the phone has

- **Goal.** From the first start to a room.
- **Read first.** design-phone 7.3, 7.5, 8, 12, 16, 17, 18.
- **Build.** `src/phone/`: the list of computers, pair with the camera or a text, the six digits, "Connecting" from the first frame with "Choose another computer", the lock, the line with no connection, one sentence for each reason, "It is not known if this action was done", "This phone" (lock, notices with their limit and "Show room and agent names", the version, the log, remove this computer, remove another phone, turn off remote access, start again on this phone).
- **Owns.** `src/phone/**`, `src/features/composer/Composer.tsx` (the kept text only), `mobile/src-tauri/src/**` (small corrections, listed in the PR).
- **Acceptance.** A test for each reason and each step. No state shows an empty screen.
- **Depends on.** 3.1, 3.2. **Size M. Live: no.**

### 4.2 Builds, signing and CI

- **Goal.** The `.apk` and the `.ipa` come from CI, and each PR stays as fast as today.
- **Read first.** design-phone 20, 21.3; `vibe-code` `mobile/scripts/**`, `.github/workflows/{mobile,release}.yml`.
- **Build.** The path filter and the Linux job for the phone crate in `ci.yml`, and `build:phone` in the Linux job. `mobile.yml` with the emulator, the simulator and the screenshots, on PRs into `main`, on tags, by hand and each week on `develop`. The mobile jobs add the Android and iOS targets with `rustup target add`. The release check of design 7.5 (a patch release keeps the snapshot of its minor version). The two jobs in `release.yml`, with the hashes and the attestation; the build jobs get no write token, and only the signing step gets the key. With no key, the release makes no `.apk` and says so.
- **Owns.** `.github/workflows/**`, `mobile/scripts/**`, `scripts/release-*.mjs` (the version check only).
- **Acceptance.** One run of `mobile.yml` by hand on the branch passes, with both screenshots. The PR gives the time of each job and compares the time of a PR before and after. `sign-apk.sh` passes with a new test key and fails for a wrong certificate.
- **Depends on.** 3.1. P0 for the real key (the code does not wait for it). **Size M. Live: no (CI runs an emulator with the mock computer).**

### 4.3 The scenario test of the whole path

- **Goal.** One test that does what the user does, with no phone and no network.
- **Read first.** design-phone 6, 11, 21.1; `src-tauri/tests/m5_scenario.rs`.
- **Build.** `src-tauri/tests/remote_scenario.rs`: the client of 1.2 pairs with a full core with `FakeDriver`, creates a room as the wizard does, posts, answers an approval with a wide rule by its ID, turns the switch of #500 on (without `confirmed` the core refuses it) and off, decides a message, changes a setting that a second client sees, loses the connection in a change, comes back, gets removed. A second part uses a slow link. Fix small faults that it finds; report large ones.
- **Owns.** `src-tauri/tests/remote_scenario.rs`, `src-tauri/tests/common/**` (helpers for the remote tests), `src-tauri/src/remote/**` (small fixes, listed in the PR).
- **Acceptance.** 50 runs in a row pass on the machine of the agent, and CI passes on the three systems.
- **Depends on.** 2.1, 3.3 (for `list_folders`). **Size M. Live: no.**

---

## Wave 5

### 5.1 Security review of the whole epic

- **Goal.** A second reader checks the promise of the design against the code.
- **Read first.** design-phone 5, 8, 9, 16, 19; PRD 12; the whole diff of the epic.
- **Build.** Check each row of 9.6, 9.7 and 19.2, the confirmation of 16.1, and each rule of 19.4 against the code, and name the test that proves it. On Linux and Windows in CI, check what a command in the sandbox of Ask and Edit in worktree can reach in the key store, and write the result into design section 9.6 and 24. Write a missing test. Fix each fault, or stop and report a large one. A possible attack that is not fixed goes to the owner in private, not into a public issue or PR.
- **Owns.** `src-tauri/src/remote/**`, `src-tauri/remote/**`, `src-tauri/tests/remote_*.rs`, `mobile/src-tauri/src/**`.
- **Acceptance.** The PR has a table: the rule, the code, the test. No fault with a high rating is open.
- **Depends on.** Waves 0 to 4. **Size M, high risk. Live: no.**

### 5.2 The guide and the documentation site

- **Goal.** A user can install, pair and understand the limits.
- **Read first.** design-phone 9.5, 9.6, 13, 17 to 20, 21.4.
- **Build.** `docs/phone.md`: how it works for a developer, the scripts, the owner steps with an empty result table, what is not verified. New pages of the documentation site (`site/`; the README keeps only a short section with links, and the privacy sentences of 19.3, by the coordinator decision of PR #634): install on Android and iPhone (the text of design 20.2: the 7 days, the computer on the same Wi-Fi, Developer Mode, the signing tool, the Local Network question), pair, the texts of 19.3, the relays with the vendor sentence of 18, the notifications, what to do with a lost phone, the question of macOS after an update (9.5). `AGENTS.md`: the commands and the state. Add each new page to the sidebar in `site/.vitepress/config.mts`.
- **Owns.** `docs/phone.md`, the new pages in `site/` and their sidebar lines, `README.md` (a short section with links, and the privacy points), `AGENTS.md`, the PRD (the state only).
- **Acceptance.** Each step of the guide was checked against the code. No sentence promises what section 24 lists as not verified.
- **Depends on.** 4.1, 4.2. **Size S. Live: no.**

---

## Owner steps

### P0 The Android signing key

Before the first release build with an `.apk`, about 15 minutes. Make a new key with the command that 4.2 puts into `docs/phone.md`. Keep two backups in different places. Put it into the secrets of the release environment. Give the agents only the fingerprint of the certificate, never the file or the password.

### P1 The session with real phones

Design 21.4, about two hours, with an Android phone, an iPhone and the release build. Steps 1 and 13 need a Mac or a Windows computer with a signing tool. The plan was that the release waits for steps 1 to 12. Owner decision of 1 January 2027 ("We can push this without testing phones"): `v0.2.0` does not wait for this session, and the session comes after the release (`docs/design-phone.md`, section 21.4). Write each result into `docs/phone.md`. Remove names, addresses, codes and IDs from the text and the screenshots first.
