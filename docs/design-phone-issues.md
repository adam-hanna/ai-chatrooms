# Phone app issue drafts

These are the drafts of the issues of `docs/design-phone.md` (epic #486): 17 issues for agents and two owner steps (P0, P1). They are not on GitHub. The orchestrator opens them after the owner answered section 23 of the design. The rules of `AGENTS.md` and of the coder base apply to each one.

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own. For a part that comes from `vibe-code`, read the named file at commit `1cf7236` and section 3 of the design with its list of faults.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. After wave 0, a change of the shared glue (`src-tauri/remote/src/{wire.rs,surface.rs,view.rs}`, `events.rs`, `command_list.rs`, `commands.rs`, `state.rs`, `lib.rs`, `src/core/**`, `src/state/**`, `package.json`, `vite.config.ts`) waits for the orchestrator, except where an issue owns the file.
- A contract change goes into `docs/design-phone.md` in the same PR.
- **No test and no run contacts a relay, the lookup service or another computer.** An endpoint in a test uses 127.0.0.1 only, with no relay and no lookup. Only the owner steps use a real network.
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
| 2 | 0.2, 0.3 | |
| 3 | 1.1, 1.2, 1.3 | |
| 4 | 2.1, 2.2, 2.3 | P0 (owner) can run at any time from here |
| 5 | 3.1, 3.2, 3.3 | |
| 6 | 4.1, 4.2, 4.3 | |
| 7 | 5.1, 5.2 | P1 (owner) with the build of 4.2 and the fixes of 5.1 |

The longest chain is 0.1, 0.2, 1.1, 2.1, 3.1, 4.1, 5.1. When a place is free early, 3.2 can start in step 4: it needs only 0.3, 1.3, #499 and #500.

Two files have two owners at the same time. In step 2, 0.2 edits the types and the lists of `src/core/{commands,events}.ts`, and 0.3 only the import and the call. `src-tauri/Cargo.lock` changes in 1.1 and 1.2, and in 2.3: the PR that merges second makes the file again from its merge.

The update work (#485) edits `lib.rs`, `state.rs`, `release.yml` and the settings page too. #499 edits the approvals tray and `answer_approval`. #500 edits the room settings, the wizard, the agent form and the badges. Merge #499 and #500 before step 5: 3.2 and 3.3 give their UI the narrow layout, and protocol number 1 then has their types from the start. #500 and 1.3 share `src/features/roomSettings/**`, so do not run them at the same time. The orchestrator orders the other PRs that touch the same file. Design section 16.2 and 16.3 say what the phone needs from the two issues: tell it to their agents.

---

## Wave 0

### 0.1 The shared crate, the surface and the wire types

- **Goal.** The new crate `aichatrooms-remote` with the frames and the rule for each command and event, and the tests that force a decision. No network code.
- **Read first.** design-phone 4.1, 4.2, 5, 7, 9.3, 16.
- **Contract.**
  - `src-tauri/Cargo.toml`: the workspace with the member `remote`. The scripts `test:rust`, `lint:rust`, `fmt:rust`, `fmt:rust:check`, `bindings` and `build:rust` include it. Check that `pnpm test:rust --test <name>` and the feature `no-login-shell` still work.
  - `remote/src/wire.rs`: each type of design 7.2, the close codes, the limits of 6.5 and 7.1, the framing, the version range, `Debug` with no content. All **for real**, with tests for a length that is too large, a cut frame and an unknown type.
  - `remote/src/surface.rs`: each type and each entry of design 5, with the functions of `Confirm` (a PR of #499 or #500 that merges later changes its own entry). Check the column "Tells" against the code and correct the table of the design. The entries of the new commands come with 0.2.
  - `remote/src/pairing.rs`: the QR text (write, read) and the six digits, with fixed test values.
  - `remote/src/view.rs`: the types for the UI (`RemoteAccessView`, `PairedPhone`, `LivePairing`, `StayAwake`, `RemoteState`, `LinkState`, `Reason`, the surface as a list for the UI), with ts-rs.
  - `src-tauri/tests/remote_surface.rs`: the five tests of 5.1 and the snapshot of 7.5; the script `remote:snapshot`.
  - `tests/architecture.rs`: the rules of 4.2. `src/core/bindings.test.ts`: the types of both crates.
  - `AGENTS.md`: the exception text of 9.3, a row for this design in the table, the new folders in the layout, the rule for a new command (write its entry in the surface).
- **Owns.** `src-tauri/remote/**`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `package.json` (scripts), `scripts/{bindings,test-rust,check}.mjs`, `scripts/remote-snapshot.mjs`, `src-tauri/tests/{remote_surface.rs,architecture.rs}`, `src/core/bindings.test.ts`, `src/bindings/**`, `AGENTS.md`.
- **Acceptance.** `pnpm check` and CI pass on the three systems. A command that is added to `command_list.rs` with no entry fails the test with a text that names the file to edit.
- **Depends on.** The answer of the owner to decision 5 (section 23). **Size M, high risk. Live: no.**

### 0.2 The contracts in the core: events, commands, the fan-out point, stubs

- **Goal.** Each hook in the core that the later issues fill, so that they do not edit the same files.
- **Read first.** design-phone 4.2, 5.4, 6.2, 6.5, 9.1, 11.1, 13.1, 15.
- **Contract.**
  - `events.rs`: `data://changed` and `remote://changed`; `FanoutSink` with one target (the window) **for real**, with a hook to add and remove a target under the lock.
  - Each command that changes a part of 11.1 sends `data://changed` after its write, **for real**. `Core` gets the way to send it.
  - `app_info_with(&Core)`. The optional argument `resultPreviewBytes` of `read_transcript` and `read_turn`, **for real**, with the default of today.
  - The commands `get_remote_access`, `set_remote_access`, `begin_pairing`, `cancel_pairing`, `revoke_phone` and `list_folders` as stubs (`NotImplemented`), with their entries in the surface and in `src/core/commands.ts`.
  - `state.rs`: the start of `RemoteService` after the core is ready and its stop first in the shutdown (a stub); the read of `remote.json` before the core is known is a call of `remote::settings`. `lib.rs`: the calls into `background::on_close`, `on_reopen`, `on_setup` (stubs that keep the behaviour of today). `notify/`: the hook that gives each notice also to the phones, before the rule about the window in front.
- **Owns.** `src-tauri/src/{events.rs,state.rs,lib.rs,command_list.rs,commands.rs}`, `src-tauri/src/commands/**`, `src-tauri/src/notify/**` (the hook), `src-tauri/src/remote/mod.rs`, `src-tauri/src/background/mod.rs`, `src-tauri/remote/src/surface.rs` (the new entries), `src/core/{commands,events}.ts`, `src/bindings/**`, `src-tauri/tests/ipc.rs`.
- **Acceptance.** Each test of today passes with no change of its assertions, except the lists of commands and events. A test for each part of `DataPart`: the write of its command sends the event, and a write that fails sends none. The window gets the events in the order of today.
- **Depends on.** 0.1. **Size M, high risk. Live: no.**

### 0.3 The UI seam and the phone build in a browser

- **Goal.** One UI, two builds. The phone form runs in a browser with the fake core.
- **Read first.** design-phone 4.3, 14.1, 21.2.
- **Contract.** `src/core/transport.ts` (the only file of the desktop build that imports `@tauri-apps/api`), `src/core/platform.ts`, `src/boot.tsx`, `src/features/remote/entry.tsx` (empty), their phone files in `src/phone/`, the list of exchanged modules in the Vite configuration, the scripts `dev:phone` and `build:phone`. `data-form` on `<html>`. A test compares the list with the files, and a test fails for an import of Tauri in another file. A test fails for a rule in a `*.phone.css` that does not start with `[data-form="phone"]`. Move `fakeCore.ts` data so that `dev:phone` can use it, and keep it out of the desktop bundle.
- **Owns.** `src/core/{transport,platform}.ts`, `src/core/commands.ts` and `src/core/events.ts` (the import and the call only), `src/features/agentView/api.ts`, `src/main.tsx`, `src/boot.tsx`, `src/phone/**`, `src/features/remote/entry.tsx`, `vite.config.ts`, `tsconfig*.json`, `package.json` (scripts), `src/state/fakeCore.ts`.
- **Do not touch.** The types and the lists in `src/core/{commands,events}.ts`: 0.2 owns them.
- **Acceptance.** `pnpm check`, `pnpm bundle`. The desktop bundle holds no code of `src/phone/` (a test reads the output). `pnpm dev:phone` shows a room with recorded data.
- **Depends on.** 0.1. **Size M. Live: no.**

---

## Wave 1

### 1.1 The desktop side: endpoint, key, settings file, pairing

- **Goal.** The desktop app can turn on remote access, show a code, ask the user and keep a list of phones. No calls yet: a paired phone gets its Welcome.
- **Read first.** design-phone 7.1 to 7.4, 8, 9, 10, 19; `vibe-code` `src-tauri/src/remote/{endpoint,handshake,identity,pairing,settings,store}.rs`.
- **Build.** `remote/{settings,identity,endpoint,pairing}.rs` and the state machine of `remote/mod.rs`; the bodies of the five commands; the two questions of the OS (8.2) behind a trait with a stand-in for tests; the early filter and the counts (8.5); the keychain behind a trait, the file store of a debug build, the store in memory. `iroh` with the features of section 10.
- **Owns.** `src-tauri/src/remote/{mod,settings,identity,endpoint,pairing}.rs`, `src-tauri/src/commands/remote.rs`, `src-tauri/Cargo.toml` and `Cargo.lock` (the new crates of the desktop), `src-tauri/tests/{remote_pairing,remote_settings,remote_off}.rs`.
- **Acceptance.** The tests of design 21.1 with these names pass. Each failure of 9.2 and 9.4 gives its state and its text, and leaves the file as it was. The release build has no file store for the key (a test with `cfg`). `pnpm bundle` passes, and the PR names the change of the size and of the build time.
- **Out of scope.** The bridge (2.1), the page (2.2).
- **Depends on.** 0.2. **Size L, high risk. Live: no.**

### 1.2 The client that the phone uses

- **Goal.** The phone side of the protocol as a library with no Tauri: dial, retry, call, events, pairing, the list of computers.
- **Read first.** design-phone 6.3, 6.4, 7, 8; `vibe-code` `remote/src/{client,paired,control}.rs`, `mobile/src-tauri/src/{link,pairing}.rs`.
- **Build.** `remote/src/{client,paired,identity}.rs` and the phone part of the pairing. A trait for the connection, so that the tests of the retry need no network. The open changes and their second send with the same ID; the rule for a new `bootId`. The clock is an argument.
- **Owns.** `src-tauri/remote/src/{client,paired,identity,lib}.rs`, `src-tauri/remote/Cargo.toml`, `src-tauri/remote/tests/**`, `src-tauri/Cargo.lock` (the crate).
- **Acceptance.** Tests with a stand-in computer: each close code gives the right reason and the right "stop" or "try again"; the waits of 7.4; a change that was open at a break; a new `bootId`; a pairing with a lost last answer. No task and no connection is left after a stop.
- **Depends on.** 0.1 (0.2 only for the merge order). **Size L. Live: no.**

### 1.3 Two screens that change the same thing

- **Goal.** The desktop UI follows each change that it did not make itself.
- **Read first.** design-phone 11; `src/state/controller.ts`, `gate.ts`.
- **Build.** `data://changed` in the controller and in each page that shows such a part. The line "This changed on another device." in the forms that have an edit. The deleted room. `mark_room_read` only in front. The pages of today read again at `core://resync` only while they show; the same rule applies here.
- **Owns.** `src/state/**` (not `fakeCore.ts` data), `src/features/{settings,templates,trust,roomSettings}/**`, `src/features/agentForm/RulesList.tsx`, `src/features/members/{EditAgent.tsx,useWorktreeStatus.ts}`.
- **Acceptance.** Tests with two stores on one fake core: each part of `DataPart`; a form with an edit keeps its text; an approval that the other screen answered goes away and the late answer shows the text of today.
- **Depends on.** 0.2, 0.3. **Size M. Live: no.**

---

## Wave 2

### 2.1 The bridge: calls, the ledger, the event lanes

- **Goal.** A paired phone can call each permitted command and gets each event in order.
- **Read first.** design-phone 5, 6, 7, 11, 17.
- **Build.** `remote/bridge.rs` with one macro list for the arms, the check of the surface and of `confirmed`, the ledger, the limits of size; `remote/phones.rs` with the lanes, the credit, the interest, the join of live texts, the notices; the second kind of target in `FanoutSink`; the revoke and the replace of a connection; the log line for each change.
- **Owns.** `src-tauri/src/remote/{bridge,phones}.rs`, `src-tauri/src/remote/{mod,endpoint}.rs` (the start of the bridge), `src-tauri/src/events.rs` (the lanes and the fan-out), `src-tauri/src/state.rs` (the hooks of 0.2), `src-tauri/tests/{remote_loopback,remote_order,remote_slow,remote_ledger}.rs`.
- **Acceptance.** The four test files pass (design 21.1). `remote_slow` prints the bytes of the open of a room with 50 messages and 5 turns; the PR has the number. A phone that never sends an `Ack` does not grow the memory and does not delay the window. No task is left after the end of the core, inside the time limit of today.
- **Depends on.** 1.1, 1.2. **Size L, high risk. Live: no.**

### 2.2 The settings group "Remote access" on the desktop

- **Goal.** The user turns remote access on, pairs a phone and removes one.
- **Read first.** design-phone 8, 9.1, 9.4, 10, 13, 18, 19.3.
- **Build.** The group in `src/features/remote/`: the switch with its state and the reason of a failure, the QR code (drawn as SVG with no inline style) with the text to copy and the time left, the list of phones, start at login, stay awake, own relay, "Reset remote access". The texts of 19.3 and 18 next to the switch.
- **Owns.** `src/features/remote/**`, `src/features/settings/SettingsPage.tsx` (the one entry).
- **Acceptance.** Each state of `RemoteAccessView` has a test. The code goes away at a close of the page, and `cancel_pairing` runs. `pnpm bundle`: the QR code shows under the strict policy.
- **Depends on.** 0.3, 1.1, 1.3. **Size M. Live: no.**

### 2.3 Tray, close, start at login, stay awake

- **Goal.** The app stays reachable with no open window while remote access is on.
- **Read first.** design-phone 13; PRD 5, "Linux"; `vibe-code` `src-tauri/src/{autostart,awake}.rs`.
- **Build.** `background/{tray,close,autostart,awake}.rs`, each with a pure rule and a thin call to the OS behind a trait. The argument `--hidden`. The tray library in the `.deb` and in the AppImage, with a check in the smoke scripts of the release.
- **Owns.** `src-tauri/src/background/**`, `src-tauri/src/lib.rs`, `src-tauri/src/instance.rs` (only when the second start needs it), `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `Cargo.lock` (the features and the crates), `src-tauri/icons/**` (the tray icon), `scripts/release-linux.mjs`, `scripts/release-smoke-linux*.mjs`, `docs/windows.md` (what is not verified).
- **Acceptance.** A test for each row of the table of 13.1, for "agents work", and for the argument. No test writes a login entry of the machine. By hand on macOS in a dev build: hide, show from the Dock, quit from the tray; the PR says what was seen. `pnpm bundle`.
- **Depends on.** 1.1. **Size M. Live: no.**

---

## Wave 3

### 3.1 The phone app in Rust

- **Goal.** The Tauri mobile app: the link, the key, the lock, the second question, the notices, the mock computer.
- **Read first.** design-phone 4.1, 7, 9.3, 12, 16, 17, 19.4, 20.1; `vibe-code` `mobile/src-tauri/**`.
- **Build.** `mobile/src-tauri` with its own lock file, the icons, the strict policy, the Android and iOS projects, the plugins (barcode, biometric, notification). `remote_call` checks the lock and the surface. One `core://resync` after each Welcome and each unlock. The commands of the phone screens (computers, pair, remove, lock, this phone, the log). The feature `mock-computer`, only in a debug build. The host tests of the crate.
- **Owns.** `mobile/**` (not `mobile/scripts/`), `package.json` (the scripts `phone:*`), `.gitignore`.
- **Acceptance.** `pnpm phone:test` on the host passes. A command while the app is locked, and a risky command with no proof, do not leave the phone (tests). No room content is on the disk of the phone (a test of the files that the crate writes). When the machine has the Android or iOS tools, build once with the mock computer and put the result in the PR; else say that 4.2 does it first.
- **Depends on.** 1.2, 2.1, 0.3. **Size L, high risk. Live: no.**

### 3.2 The narrow layout A: rooms, chat, agents, approvals

- **Goal.** The daily work on a phone.
- **Read first.** design-phone 6.5, 14, 16; `docs/design-agent-view.md` 3 and 4.
- **Build.** The app shell with one page at a time and the back stack, the list of rooms, the room page with Chat, Agents and Members, the timeline, the composer, the view "Agents" with 5 turns and "Show all", the approvals page with the choices of the core for "Always allow" (design 16.2; no rule logic in the UI). "Full auto" in the list of rooms and in the header of the room (design 16.3). A tap form for each hover text in these features.
- **Owns.** `src/App.tsx`, `src/App.phone.css`, `src/phone/nav.ts`, `src/features/{sidebar,room,timeline,composer,agentView,approvals,markdown}/**`.
- **Acceptance.** A test for each screen of 14.2 in the phone form. The desktop tests pass with no change. Screenshots from `pnpm dev:phone` at 360 × 740 and 430 × 930, upright and on the side, in the PR.
- **Depends on.** 0.3, 1.3, #499, and #500 for the sign in the header. **Size L. Live: no.**

### 3.3 The narrow layout B: wizard with folder browser, forms, members, settings

- **Goal.** Create a room, change an agent and change the settings on a phone.
- **Read first.** design-phone 14, 15, 16.3, 5.4.
- **Build.** The body of `list_folders` with its tests (a link out of a root, a hidden name, 501 folders, a read that hangs). The browser in the wizard. The wizard, the agent forms, the members list and the card, the room settings, the templates, the trust dialog, the dialogs as sheets, the settings pages. The switch "Full auto for every agent" in the room settings and in the wizard, and the line in the form for a new agent (design 16.3). Actions that work only at the computer do not show.
- **Owns.** `src-tauri/src/commands/folders.rs`, `src-tauri/tests/folders.rs`, `src/features/{wizard,agentForm,members,roomSettings,templates,trust,settings}/**`.
- **Acceptance.** As 3.2, for its screens. Each step of the wizard works with the keyboard of the phone open (a test of the scroll into view, and P1).
- **Depends on.** 0.3, 1.3, 2.2 (the settings page), #500. **Size L. Live: no.**

---

## Wave 4

### 4.1 The screens that only the phone has

- **Goal.** From the first start to a room.
- **Read first.** design-phone 7.3, 7.5, 8, 12, 16, 17, 18.
- **Build.** `src/phone/`: the list of computers, pair with the camera or a text, the six digits, "Connecting" from the first frame with "Choose another computer", the lock, the line with no connection, one sentence for each reason, "It is not known if this action was done", "This phone" (lock, notices with their limit, the version, the log, remove).
- **Owns.** `src/phone/**`, `src/features/composer/Composer.tsx` (the kept text only), `mobile/src-tauri/src/**` (small corrections, listed in the PR).
- **Acceptance.** A test for each reason and each step. No state shows an empty screen.
- **Depends on.** 3.1, 3.2. **Size M. Live: no.**

### 4.2 Builds, signing and CI

- **Goal.** The `.apk` and the `.ipa` come from CI, and each PR stays as fast as today.
- **Read first.** design-phone 20, 21.3; `vibe-code` `mobile/scripts/**`, `.github/workflows/{mobile,release}.yml`.
- **Build.** The path filter and the Linux job for the phone crate in `ci.yml`. `mobile.yml` with the emulator, the simulator and the screenshots. The two jobs in `release.yml`, with the hashes and the attestation; the build jobs get no write token, and only the signing step gets the key. With no key, the release makes no `.apk` and says so.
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
- **Build.** Check each row of 9.6 and 19.2 and each rule of 19.4 against the code, and name the test that proves it. Write a missing test. Fix each fault, or stop and report a large one. A possible attack that is not fixed goes to the owner in private, not into a public issue or PR.
- **Owns.** `src-tauri/src/remote/**`, `src-tauri/remote/**`, `src-tauri/tests/remote_*.rs`, `mobile/src-tauri/src/**`.
- **Acceptance.** The PR has a table: the rule, the code, the test. No fault with a high rating is open.
- **Depends on.** Waves 0 to 4. **Size M, high risk. Live: no.**

### 5.2 The guide and the README

- **Goal.** A user can install, pair and understand the limits.
- **Read first.** design-phone 9.5, 9.6, 13, 17 to 20, 21.4.
- **Build.** `docs/phone.md`: how it works for a developer, the scripts, the owner steps with an empty result table, what is not verified. README: install on Android and iPhone (with the 7 days), pair, the texts of 19.3, the relays, the notifications, what to do with a lost phone. `AGENTS.md`: the commands and the state. The pages for the documentation site of `v0.2.0`, when that site exists.
- **Owns.** `docs/phone.md`, `README.md`, `AGENTS.md`, the PRD (the state only).
- **Acceptance.** Each step of the guide was checked against the code. No sentence promises what section 24 lists as not verified.
- **Depends on.** 4.1, 4.2. **Size S. Live: no.**

---

## Owner steps

### P0 The Android signing key

Before the first release build with an `.apk`, about 15 minutes. Make a new key with the command that 4.2 puts into `docs/phone.md`. Keep two backups in different places. Put it into the secrets of the release environment. Give the agents only the fingerprint of the certificate, never the file or the password.

### P1 The session with real phones

Design 21.4, about two hours, with an Android phone, an iPhone and the release build. The release waits for steps 1 to 12. Write each result into `docs/phone.md`. Remove names, addresses, codes and IDs from the text and the screenshots first.
