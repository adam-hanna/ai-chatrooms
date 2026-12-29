# M4 issue drafts

These are the drafts of the M4 issues of `docs/design-m4.md`, section 19 (20 coding issues and the owner steps F0, F1, L3, L4, L5). The owner decided section 18 of that file on 13 and 14 December 2026, so the orchestrator can open them on GitHub. Each issue names the design sections that it builds. The rules of `AGENTS.md` and of the coder base apply to each one. A draft overrides the body of an older GitHub issue with the same subject (#231, #307, #311, #33).

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. A change of the wave 0 glue (`supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs`, `supervisor/mod.rs`, `supervisor/models.rs`, `supervisor/sessions.rs`, `hub/actor.rs`, `hub/mod.rs`, `drivers/mod.rs`, `events.rs`, `command_list.rs`, `commands.rs`, `src/core/**`, `src/state/**`) waits for the orchestrator. The one exception is the two named parts that issue 1.3 owns.
- Two files are shared in a wave: `tests/m1_scenario.rs` (each issue edits only its own `STUBS_M4_<issue>` line) and `docs/design-m4.md` (each issue changes only the contract that it builds). 0.1a and 0.1b own named parts of the same files and run one after the other.
- A contract change goes into `docs/design-m4.md` in the same PR (section 16 of that file).
- Each test uses `FakeDriver`, a stand-in CLI or a stand-in panel. Never run the real `claude` or `codex` CLI unless the issue says "Live: yes" and the owner approved the run. Never read or write the real data directory or `~/Library/Application Support`.
- No provider name in `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`, `catalog/`, `notify/`, `export/`, `src/features/`, `src/state/`.
- A result of an owner step or a live run goes into a public file only after the scrub of design-m4 11.2 (home folder, user name, host name, e-mail, plan values, IDs).
- The PR says `Closes #N` and cites the PRD and design sections.

---

## Wave 0

### 0.1a M4 contracts A: model types, catalog, driver trait, `ReadyProvider` into `DriverContext`, `ModelList`, factories, plugins

- **Goal.** The contracts that the drivers, the catalog and `cli_env` build on, with the parts named "for real" below. No M4 behaviour else.
- **Read first.** design-m4 sections 2, 3.1 to 3.3, 5.2, 5.4, 6.3 (the first rule), 7.2, 16; design-m3 section 15 ("Adjustments of the contracts issue", the pattern to copy).
- **Contract.**
  - `model/`: **each** M4 type of design-m4 3.1, 3.2 and 3.3 with ts-rs derives and `serde(default)` for each new field (`AgentDefaults.roles`, `RoleDefault`, `ProviderSettings`, `NotificationSettings` with `api_key_route`, the `ProviderStatus` fields, `ProviderTexts`, `CliSource`, `CapabilityView.steer`, `MessageDraft.urgent`, `DataInfo`, `ExportFormat`, `ExportReceipt`, `ModelOptions`, `TurnEventKind::Steered`, `CredentialState::OtherCredential`, `RoomEventKind::RouteChanged`, `RoomDeleted`); `pnpm bindings`. 0.1b changes no type of `model/`.
  - `catalog/`: the types, `builtin()` and `load()` of 5.2 **for real**, with `src-tauri/providers.json` holding the facts that `ProviderDescriptor` holds today (names, executable names, login commands), `TESTED_VERSIONS` of both parsers (moved), the M3 texts of `providerText.ts` (copied word for word; the constants stay until issue 4.3 deletes them), and an empty `fallbackModels`. The user file reader of 5.3 is a stub that gives `OverlayState::Absent`. The parser tests that read `TESTED_VERSIONS` read the catalog.
  - `drivers/mod.rs`: `ProviderDescriptor` without the data fields and with `key_variables` (empty in both drivers for now); `DriverContext.route`; `ModelList` and the new return type of `AgentDriver::list_models` (5.4, 7.2); `DriverEvent::InputsCancelled`; `DriverError::NotSteerable`. Both real drivers return `ModelList { from_fallback: false }`.
  - The factories: `claude::factory::new_factory` and `codex::factory::new_factory` (and their `_with_limits`, `_with` forms for tests) take their `ProviderEntry` (5.4); the Claude factory hands `fallback_models` to the driver constructor (a field, unused until 2.2).
  - `state.rs`: `state::start` loads the catalog after the data directory is known and before it makes the factories, and gives it to `ProviderService` (5.4). `cli_env` reads the names from the catalog.
  - `FakeDriver` and `FakeProvider` compile with the new fields and get two knobs for later tests: a scripted credential state and a scripted route of `SessionReady`. The fake has no start check of the route, so the scripted route decides (issue 1.3 needs this before 3.2).
  - **`ReadyProvider` into `DriverContext`, for real** (6.3, first rule): `ReadyProvider` gets `env: Arc<AgentEnv>` and `route: Route` (the stripped environment and `Subscription` until 3.2; `Debug` shows a count). The three places that build a `DriverContext` (`LaunchJob::prepare` in `supervisor/actor/mod.rs`, `read_models` in `supervisor/models.rs`, `OpenDriver::new` in `supervisor/sessions.rs`) take `ready.env` and `ready.route`. A test proves that each of the three gets the environment of `ReadyProvider`, not `ProviderService::env()`.
  - **The model list path, for real**: `supervisor/models.rs` (cache, task result, `ModelsReply`), `SupervisorHandle::list_models` (`supervisor/mod.rs`) and the manager arm (`supervisor/manager.rs`) carry `ModelList`; `list_models` in `commands/providers.rs` returns `ModelOptions`; `src/core/commands.ts` and the `list_models` call of `src/state/` use the new type; the agent form reads `ModelOptions.models`.
  - `lib.rs`: register `tauri-plugin-dialog`, `tauri-plugin-opener` and `tauri-plugin-notification` (Rust side only; `capabilities/main.json` does not change). No npm package. Check the current versions; keep each Tauri crate on the minor of `tauri` (the comment in `Cargo.toml`). Run `pnpm bundle` and the Linux build.
  - The UI status text of `OtherCredential`: a stub text in `providerText.ts` until 4.3.
- **Owns.** `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `src-tauri/src/lib.rs` (the plugin registration), `src-tauri/providers.json`, `catalog/**`, `model/**`, `src/bindings/**`, `drivers/mod.rs`, `drivers/{claude,codex}/factory.rs` (the descriptor, the entry argument), `drivers/{claude,codex}/parser.rs` (the `TESTED_VERSIONS` move only), `drivers/{claude,codex}/driver.rs` (the `list_models` return type and the constructor field only), `drivers/fake.rs` and `drivers/fake/tests.rs` (the fields and the two knobs), `cli_env/**` (the catalog names and the `ReadyProvider` fields), `state.rs` (the catalog load and the factory calls), `supervisor/models.rs`, `supervisor/sessions.rs`, `supervisor/actor/mod.rs` (`LaunchJob::prepare` only), `supervisor/mod.rs` and `supervisor/manager.rs` (the `list_models` type only), `commands/providers.rs` (`list_models` only), `src/core/commands.ts` (the `list_models` type only), `src/state/**` (the `list_models` call only), `src/features/agentForm/**` (the `ModelOptions` read and the `OtherCredential` stub text), `tests/catalog_builtin.rs`, `docs/design-m4.md`.
- **Do not touch.** Each part that 0.1b owns. `docs/drivers.md`, the PRD, `AGENTS.md`.
- **Acceptance.** `pnpm check` passes; `pnpm bundle` passes; CI passes on Linux. Each M1 to M3 test passes with no change of its assertions. The bindings test sees one file for each new type. The catalog test: the built-in file parses, each factory has an entry and each entry a factory. The UI shows the same preset texts as before. The tests of the three `DriverContext` places and of `ModelOptions` pass.
- **Depends on.** The decisions of design-m4 section 18 (done).
- **Wave 0, step 1, size M, high risk. Live: no.**

### 0.1b M4 contracts B: hub, hooks, `forget_room`, release fan-out, store stubs, commands, events, UI state

- **Goal.** The contracts of the hub, the supervisor hooks, the store and the UI boundary, with stubs, so that the issues of waves 1 to 6 fill only their own files. No M4 behaviour, except the parts named "for real" below.
- **Read first.** design-m4 sections 2, 4, 6.3 (the fan-out, `RouteChanged`, `release_gate`), 7.4, 7.6 (the hook points), 8.2, 8.3, 12 (`attach_file`), 14, 16; the merged PR of 0.1a.
- **Contract.**
  - `hub/`: `HubCommand::ClaimUrgent`, `DeleteRoom` with the dispatch in `actor.rs` and stubs in `hub/members.rs` (`NotImplemented`); `SupervisorLink::urgent` (the supervisor handle forwards it as `MemberCommand::Urgent`). **`After.urgents`, for real** (7.4): `Hub::post` fills it from the `urgent` of the stored message, and `Hub::apply` calls `urgent` after the loop of `After.wakes`. No `forget_room` on the link (8.3).
  - `supervisor/machine/`: the hook file `steer.rs` with `SteerPart`; the inputs and effects of 7.6 (redacted `Debug`); each hook call of the table "The hook points" of 7.6 in `machine/mod.rs` (`steer::*`, `session::on_release_key_route`, `session::release_gate` at the first line of `advance` and in the `SessionReady` and `Claimed` arms, `session::on_session_ready`), with stubs in `steer.rs` and `session.rs`. `MachineSetup.last_route`, and `Machine::with_setup` sets `Machine.route` from it. `Effect::DropHandoffNote` with a stub hook.
  - `supervisor/actor/`: the hook file `steer.rs`; the arms of `Effect::ClaimUrgent`, `Steer`, the transcript row and `Effect::DropHandoffNote` (to a stub `actor::session::drop_handoff_note`); `MemberCommand::Urgent` and `ReleaseKeyRoute { provider, reply }` in `on_m3_command` (the stub answers at once); the actor fills `MachineSetup.last_route` from `MemberStatus.route`.
  - `supervisor/mod.rs`, `manager.rs`: **`forget_room(room, members)`, for real** (8.3, step 1: the waiter, `pending_starts`, `early_retries`, `crashed`, the abort at `Limits::shutdown`), and the fan-out of **`release_key_route(provider)`** (the waiter, the answers, an actor end counts, `SupervisorError::Timeout(usize)` at `Limits::start`). Neither call waits in the loop of the manager. Tests: `forget_room` returns only after each task of the members ended; an actor of another room still runs; a member in `pending_starts` gets no new actor; the abort at the limit; `release_key_route` returns after each actor answered, and with `Timeout` when one does not.
  - `store/`: each signature of 4.2 and 4.3 as a stub that returns `StoreError::NotImplemented`, except the settings keys of 4.3, which are **for real**.
  - `logging.rs`: only the signature `pub fn attach_file(dir: &Path)` as a stub that does nothing (1.2 fills it).
  - Commands of 14.1 (each except `list_models`): `command_list.rs`, new areas `data.rs` and `notify.rs`, the new commands in `providers.rs`, `settings.rs`, `rooms.rs`. Each command is a thin call; the stubs return `NotImplemented`. `MessageDraft.urgent` reaches the hub (the hub ignores it until 2.1).
  - `events.rs` and `src/core/events.ts`: `room://deleted`. `src/core/commands.ts`: each new command.
  - `src/state/`: the controller calls of each new command, the reducer case of `room://deleted`, the provider settings, the notification settings, the room defaults and the data info in `UiState`. `src/features/settings/`: split `SettingsPage.tsx` into one file for each group of 14.3 (the M3 group moves with no change; the new groups render "not built yet").
  - `tests/architecture.rs`: no provider name in `catalog/`, `notify/`, `export/`; `store/hub.rs` may `DELETE` from the supervisor tables (only `delete_room`). `tests/m1_scenario.rs`: the stub list of each later issue in its own `const` (`STUBS_M4_<issue>`).
  - The frontend test of design-m4 5.5 (provider names in `src/features/` and `src/state/`), with an allow list that names `providerText.ts` until issue 4.3 empties it.
  - A frontend test that fails when a non-test file of `src/` uses `window.alert`, `window.confirm` or `window.Notification` (or the bare names `alert(`, `confirm(`, `Notification`): the plugins of 0.1a replace them in the webview, and they do not work (design-m4 6.5). `tests/architecture.rs`: `catalog` in `PROVIDER_FREE`.
- **Owns.** `src-tauri/src/{events.rs,command_list.rs,commands.rs}`, `commands/**` (not the `list_models` part), `hub/{mod.rs,actor.rs,members.rs}`, `supervisor/machine/**`, `supervisor/actor/**` (not `LaunchJob::prepare`), `supervisor/mod.rs` and `supervisor/manager.rs` (`forget_room`, the fan-out, `SupervisorError::Timeout`), `store/{mod.rs,settings.rs}` and the signatures in `store/{hub.rs,read.rs,supervisor.rs}`, `logging.rs` (the stub signature only), `src/core/**` (not the `list_models` type), `src/state/**` (not the `list_models` call), `src/features/settings/**` (the split), `src/core/providerNames.test.ts`, `tests/architecture.rs`, `tests/m1_scenario.rs`, `docs/design-m4.md`.
- **Do not touch.** Each part that 0.1a owns. `model/**` (a missing type goes back to the orchestrator). `docs/drivers.md`, the PRD, `AGENTS.md`.
- **Acceptance.** `pnpm check` passes; `pnpm bundle` passes; CI passes on Linux. Each M1 to M3 test passes with no change of its assertions. The tests of `forget_room`, `release_key_route` and `After.urgents` (an urgent message stored by a test helper reaches `SupervisorLink::urgent` after its wake) pass. Each stub returns `NotImplemented` or the M3 behaviour.
- **Depends on.** 0.1a merged.
- **Wave 0, step 2, size L, high risk. Live: no.**

### 0.2 Live checks L1 and L2 (steer); the F0 bundle and its record

- **Goal.** Replace each "not tested" of design-m4 7.3 that the steer code depends on with a tested answer, on the current CLI versions. Build the spike bundle for the owner step F0 (0.4) and record its result.
- **Read first.** design-m4 7.2, 7.3, 11.2 (F0 and the scrub), 13.2 (the P3 line), 15.3; `docs/drivers.md` "Turn control (#5)" (Steer, Interrupt while a user message waits), "Turn control (#10)" (`turn/steer`), "M3 live checks (#271)", "Agent CLIs from a Finder-launched app (#33)"; `spikes/README.md` "Run the Finder launch spike (#33)"; `tests/live_m3_checks.rs` (the pattern).
- **Contract.** None. A result that differs from 7.3 goes into the PR description as a proposed design change. The L2 answer of "a steer, then an interrupt" picks the Codex branch of 7.3 ("kept" or "not kept"); write which one in the PR description.
- **Build.**
  - `tests/live_m4_checks.rs` with the groups `l1` and `l2` (the variable `AICHATROOMS_LIVE_M4_GROUPS`, the rules of `live_common::groups`), a turn cap of 7 and 1 compaction step. It writes the steer lines raw where the M3 drivers do not have `steer` yet. Leave room for a group `l5` (issue 3.2 adds it).
  - The F0 bundle: in the worktree, run `finder/build-app.sh --label finder --turns none` in `spikes/` (the spike commands of `spikes/README.md`; the build runs no CLI). Give the owner the absolute path of `spikes/target/SpikeFinder.app` and the steps of design-m4 11.2 (F0). Do not start the bundle yourself.
  - `docs/drivers.md`: a new section "M4 live checks" with L1, L2 and the F0 result (scrubbed); the #307 P3 line of design-m4 13.2.
- **Owns.** `tests/live_m4_checks.rs`, `docs/drivers.md` (the new section, the F0 result in the #33 section, the #307 line), `tests/fixtures/claude-2.1.341/turn-control/**`, `tests/fixtures/codex-0.177.4/turn-control/**` (new recordings only, scrubbed).
- **Do not touch.** Product code, the design files, the spike sources.
- **Acceptance.** L1 records: the `command_lifecycle` lines and the `result` of a steer at a tool boundary; two steers in one turn; a held steer (new `system/init` with `user_message_uuids`); an interrupt with `cancel_queued` and a held steer (`cancelled`). L2 records: whether the `userMessage` item carries `clientUserMessageId`; two steers in one turn; a steer then `turn/interrupt` before the step ends (the `thread/read` items, and whether the next turn sees the text); the error of a steer during `thread/compact/start`. Each with the CLI version, the turn count and "Not tested" for what stays open. The F0 result is recorded, or the PR says that it waits for the owner and a follow-up commit adds it. No process left; the CLI settings files unchanged; no personal data in the commit.
- **Depends on.** The owner's approval of about 6 real turns and 1 compaction step (decision 10).
- **Wave 0 (runs next to 0.1a and 0.1b), size M. Live: yes (about 6 turns).**

### 0.3 PRD, AGENTS.md and epic changes; the sort of #293

- **Goal.** The PRD changes of design-m4 section 17 with the decisions of section 18, the `AGENTS.md` lines for M4, the new text of epic #30, and the sort of #293.
- **Read first.** design-m4 sections 1, 2, 6.3, 8, 13, 17, 18.
- **Contract.** Each row of section 17 (not row 17 until the owner decides decision 11). `AGENTS.md`: "Current state" (M3 complete, M4 design accepted), `MACHINE_PROPERTY_CASES`, the new module rules (no provider name in `catalog/`, `notify/`, `export/`; no command takes a path from the UI to write or to run; the hub never waits for the supervisor), the API-key rule of section 17 row 16 in place of "An API key is the fallback only when …", the live test commands of `live_m4_checks` and `live_m4`. Epic #30: the scope of section 1 and the "done when" of decision 9. #293: for each item of design-m4 13.3, check on `develop` that the "close" items are done (also the FakeDriver handoff-turn test); open one issue "Follow-ups after v1" in the next milestone with the "later" items and the two items of section 1 that move after v1; close #293 with a comment that lists where each item went.
- **Owns.** The PRD, `AGENTS.md`, the GitHub text of #30, #293 and the new follow-up issue.
- **Do not touch.** `docs/drivers.md` (0.2 owns it in wave 0).
- **Acceptance.** The PRD test (the card text) passes. Each changed PRD section names its design section. The epic names no deferred item as M4 scope.
- **Depends on.** The decisions (done).
- **Wave 0 (runs next to 0.1a and 0.1b), size S. Live: no.**

### 0.4 Owner step F0: the Finder double-click of the spike bundle (#33)

- **Goal.** Get the Finder double-click evidence of #33 at the start of M4, at no turn cost (design-m4 11.2, F0).
- **What the owner does.** Wait for the path from the agent of 0.2. In Finder, open the folder `spikes/target/` of that worktree and double-click `SpikeFinder` (built with `--turns none`). No window opens. Watch the screen for about 30 seconds; if macOS shows a prompt, write down its text and the program that it names before you answer it. Then send the lines of the newest log `spikes/logs/finder-finder-*.log` that `spikes/README.md` lists in step 4 (the parent program, the variable count, `PATH`, the terminal variable list, `probe 1`, `cases`, step 8). The agent scrubs them (design-m4 11.2).
- **What settles what.** Pass (parent `/sbin/launchd`, about 13 variables, `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, no terminal variable, `probe 1: ok`, `authMethod="claude.ai"`, `Logged in using ChatGPT`, no `TIMEOUT`, no prompt): the double-click gives the same environment as the `env -i open` start of the spike, and the M1 rules of `cli_env` hold for a Finder start. The `docs/drivers.md` line "Not final: no run started with a double-click in Finder" becomes final for the spike bundle. The Gatekeeper and quarantine part stays for F1, and the window and data directory part for L3. Fail (another parent, a shell variable, a `PATH` of a shell, a failed probe, a prompt, a `TIMEOUT`): the orchestrator opens a bug in wave 1 with the scrubbed lines, and issue 3.2 must fix `cli_env` before it merges.
- **Owns.** No file. 0.2 records the result.
- **Wave 0, owner step, no turn, about 5 minutes.**

---

## Wave 1

### 1.1 Provider catalog: `providers.json`, the user file, texts, version check

- **Goal.** Design-m4 section 5 complete: the user file for the Claude fallback list, the fallback models, the texts in `ProviderStatus`, and `version_tested`.
- **Read first.** design-m4 5, 6.2 (the version row), 14, 18 (decision 4); PRD 6.3, 14; `docs/drivers.md` "The `initialize` control request and the model list".
- **Contract.** `catalog::load` with the rules of 5.3 (only `fallbackModels` of a provider whose built-in entry has a list; read one time, at start); `OverlayState` and `catalog_note`; the fallback model list of the Claude entry (the aliases that the CLI accepts with `--model`); `version_tested`.
- **Build.** `catalog/overlay.rs`; the fallback model list of the Claude entry in `providers.json`. In `cli_env/service.rs`: only the `version_tested`, `texts` and `catalog_note` fill of each status (one function; 3.2 owns the rest of the file in wave 3).
- **Owns.** `catalog/**`, `src-tauri/providers.json`, `cli_env/service.rs` (the fill function only), `tests/catalog.rs`.
- **Do not touch.** Each file under `drivers/`, the route code (3.2).
- **Acceptance.** Tests for each rule of 5.3 (ignored with each reason, also a Codex `fallbackModels`; applied; absent; the app never writes the file: a test checks the size and mtime of a given file); `version_tested` for a tested, an untested and a missing version text; each text over the limit refused in the built-in file test; the user fallback list reaches the factory input.
- **Depends on.** 0.1a, 0.1b.
- **Wave 1, size M. Live: no.**

### 1.2 Rotating log files (closes #231)

- **Goal.** Design-m4 section 12.
- **Read first.** design-m4 11.2 (the scrub), 11.3, 12; `logging.rs`; `data_dir.rs`; `state.rs` (`start`, `instance::claim`); PRD 12; `docs/reference/vibe-code/app.md` section 7.
- **Contract.** `logging/rotate.rs`; the file layer with the early buffer in `logging.rs`; `logging::attach_file(dir)` called in `state::start` after `Claim::First`; the start line at `init` (version, pid); the ready line with the pid.
- **Owns.** `logging.rs`, `logging/**`, `lib.rs` (the start line only), `state.rs` (the `attach_file` call and the ready line only), `tests/log_file.rs`.
- **Do not touch.** Each other file of the core. `README.md` (3.3 writes the debug note).
- **Acceptance.** Tests with a temporary folder: rotation at the limit; at most 5 files; the modes 0700 and 0600; the early lines reach the file at `attach_file`; the buffer limit and its "dropped" line; a second `attach_file` does nothing; a second copy (a failed claim) writes no file; a folder that cannot be made turns the layer off with one warning; the M1 capture tests (no environment value, bodies only at debug) also hold for the file content; the `rmcp` cap holds in the file. No new dependency.
- **Depends on.** 0.1a, 0.1b.
- **Wave 1, size M. Live: no.**

### 1.3 Supervisor: #307, #311, the key-route release and `RouteChanged` (closes #307, #311)

- **Goal.** The fixes of design-m4 13.1 and 13.2, and the machine part of the API-key release of 6.3, before the steer work.
- **Read first.** design-m4 6.3 (the release, `RouteChanged`), 7.6 (the hook points), 13.1, 13.2; design 4.2 (the machine, the termination property); design-m3 6.3, 6.4, 10.1 (the apply path), 15 (`ready_owed`).
- **Contract.** `drop_handoff_note`, `DropHandoffNote` and `actor::session::drop_handoff_note`; `ready_owed` as a map; the #307 rows in `machine/context.rs` and `machine/session.rs`; `release_owed` by the rule of design-m4 6.3 (decided by the driver: a driver or a launch in flight, unless the route of that driver is known and is `Subscription`) with `session::on_release_key_route`; `session::release_gate` (`DropDriver` at the first moment with no turn and no step, in each state, before each other effect that starts work; at `SessionReady { ApiKey }` before the first turn; a `Claimed` batch after the flag goes back with no attempt); `session::on_session_ready` (`RouteChanged`, not for `None` to `Subscription`; clears `release_owed` on `Subscription`). The held-steer case of the release (row 15a of 7.6) is in `steer.rs` and belongs to 3.1.
- **Owns.** `supervisor/machine/context.rs` (the #307 rows), `supervisor/machine/session.rs`, `supervisor/actor/session.rs`, `store/supervisor.rs` (`drop_handoff_note`), two named parts of glue files: the field `ready_owed` and its uses in `supervisor/actor/mod.rs`, and the model of the property test of PR #305 in the test module of `supervisor/machine/mod.rs`; `tests/supervisor_key_route.rs`, `tests/m1_scenario.rs` (its stub list line only), `docs/design-m3.md` (the 6.4 order text of #311).
- **Do not touch.** Each other part of the wave 0 glue files, `machine/steer.rs`, `actor/steer.rs`.
- **Acceptance.** One machine test for each row of 13.1 and 13.2 and for each case of 6.3 (idle; running; a launch in flight with `SessionReady` on `ApiKey` and on `Subscription`; a claim in flight; a queued compaction or handoff at the end of the turn; the member state `held`; `error`; another provider; the route of the driver already `Subscription`). With FakeDriver and the `FakeProvider` knobs: a Start fresh with no open session and a stop of the core before its first turn gives no handoff note at the next start (#311); a `TurnStarted` during a compaction step is a turn of the CLI (#307); after `release_key_route` returned, no turn starts on the old driver, also with a claim in flight; the first `SessionReady` on `ApiKey` and a later one on `Subscription` give `RouteChanged`; a new member on `Subscription` and a restart of the actor give none. The termination property runs with `ReleaseKeyRoute`, and the property test of PR #305 no longer avoids the #307 input.
- **Depends on.** 0.1a, 0.1b.
- **Wave 1, size M, high risk. Live: no.**
- **Notes from 0.1b (PR #338).**
  - At `SessionReady` the launch call is still pending in the machine. The launch is complete only in `try_ready` (from `on_started`, `on_resumed` or `on_session_ready`, in each order). The glue calls `release_gate` there, before `PromptFirstTurn` and before `idle`. Do not rely on a gate in the `SessionReady` path.
  - `release_gate` also runs at the first line of `advance`, before the checks of `Stopped` and of a pending call: the hook must check both. It runs in the `Claimed` arm for a non-empty batch of the open claim; the glue then sets `claim = None` and returns the batch with no attempt, but does not set `want_claim`.
  - After `DropDriver` in `idle` the machine starts no driver by itself: a `Claimed` batch with no driver goes back. The hook must start the launch.
  - When the gate drops the driver in `try_ready`, `new_session` is already set (a new session), and `OpenSession { Adopted }` is already given (an adopted session). The hook must clear or use them.
  - `release_owed` is not in `SessionPart` yet: add it. Replace the test-only knob `SessionPart.test_gate` with the real flag, and keep the three tests `the_gate_runs_*` of `session.rs` (with the real input `ReleaseKeyRoute`).
  - `MachineSetup.last_route` and `MachineSetup.start_limit` exist. The termination property and the model of PR #305 give `ReleaseKeyRoute` and answer `DropHandoffNote` with no store change: add the clear of the note to the model.
  - Empty `STUBS_M4_320` when `drop_handoff_note` is built.

---

## Wave 2

### 2.1 Hub and store: urgent posts and claims, delete room, size limits

- **Goal.** The hub side of design-m4 7.4 and 8.3, and the size limits of 13.3.
- **Read first.** design-m4 4.2, 7.1, 7.4, 8.3, 13.3; design 3.3 (claims); design-m2 5 (routing), 7.1 (revisions); PRD 7.2, 7.4, 7.5.
- **Contract.** The urgent refusals; `@all`; the store of `urgent = 1` (then the `After.urgents` glue of 0.1b calls `SupervisorLink::urgent` after `wake`); `claim_urgent_deliveries` (only urgent, `pending`, the size limit, no turn limit, nothing in a paused room); the batch with no revision parts; `DeleteRoom` (closed only, one transaction, `room://deleted`; the hub calls no supervisor method); `delete_room` deletes each row of the room in each table, also the approvals and rules of its members, keeps open `child_processes` rows, and returns the member IDs and worktree paths; the size limits in `validate.rs` and in the commands of the compaction keep text.
- **Owns.** `hub/routing.rs`, `hub/members.rs`, `hub/validate.rs`, `store/hub.rs`, `commands/rooms.rs`, `commands/context.rs` (the keep text limit only), `tests/hub_urgent.rs`, `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** `hub/actor.rs`, `supervisor/**`, `commands/data.rs` (4.1).
- **Acceptance.** One test through the real hub for each refusal of 7.4; an urgent `@all`; the urgent claim takes only urgent deliveries and leaves the others `pending`; a paused room gives nothing; `finish_revs` writes nothing for the batch; one `FinishInputs` with a turn input and a steered input counts one turn; a delete of a running room is refused; after a delete no row of the room is left (a test counts each table); a second room is unchanged; each size limit at its limit and one over it.
- **Depends on.** 0.1a, 0.1b.
- **Wave 2, size M. Live: no.**
- **Notes from 0.1b (PR #338).**
  - `hub/routing.rs` sets `urgent: false` today. When it stores `urgent`, `post` calls `urgent` after `wake` with no other change. Acceptance: a test of an urgent post through the real hub (with routing) gives `wake`, then `urgent`, for each agent recipient and not for the human. Then remove the test-only field `Hub.test_urgent` of `hub/actor.rs` (its declaration, its init and the four lines in `post`), and change the test `post_of_an_urgent_message_gives_urgent_after_the_wakes` to post a draft with `urgent: true`. This removal is granted: it is the one edit of `hub/actor.rs` that this issue may make.
  - `claim_urgent` returns `(Claim, Option<UiEvent>, After)`: give the `MemberChanged` event of the state before the claim for a batch, so that `answer_claim` can return a dropped claim. Put no entry in `input_revs` for the urgent input.
  - `delete_room` of the hub must also clear the memory of the hub for the room (`last_turn_depths`, `slot_waiters`, `deadlines`, `input_revs`).
  - `tests/architecture.rs` permits a `DELETE` of `turns`, `turn_events`, `sessions` and `approvals` only inside the function with the name `delete_room` in `store/hub.rs`. A helper function with another name fails the check.
  - Empty `STUBS_M4_321` when both stubs are built.


### 2.2 Claude driver: steer, the route check, the fallback models

- **Goal.** `steer` of the Claude driver (design-m4 7.2, 7.3), the route checks with `DriverContext.route` (6.4), and the fallback model list (5.2).
- **Read first.** design-m4 5.2, 5.4, 6.3 (the per-turn table), 6.4, 7.2, 7.3; design 5.4 (the Claude parser, the steered inputs, #195, #201); `docs/drivers.md` "Steer", "Interrupt while a user message waits", "M4 live checks" (0.2), "Subscription route (#32)" (signals 1 and 2); `docs/reference/vibe-code/claude-code.md`.
- **Contract.** `steer` writes the user line with the input `uuid` (never `priority`), calls `StreamParser::on_steer`, and returns after the write. `NotSteerable` when no turn runs, in a turn of the CLI, during a slash command step, or when a turn is ending. `InputsCancelled` for each steered input in the `cancelled` list of the interrupt reply, or with `cancelled` and no earlier `started`; never for an input that a `result` lists in `user_message_uuids`: a started steer of an interrupted turn goes into the `inputs` of its `TurnCompleted` (design-m4 7.3, #315). A lost `started` line must not end one input two times. A held steer gets `TurnStarted` with a new ID. `Capabilities.steer: true`. The start check of 6.4 for both routes (`route_from_account` with the expected route). `InitInfo` gives `api_key_source` and `served_by_anthropic`, and `driver.rs` checks each turn against the route (6.3). `list_models` returns the fallback list of the factory (`from_fallback: true`) when the `initialize` model list cannot be read.
- **Owns.** `drivers/claude/**` except `factory.rs`, `tests/claude_driver.rs`, `tests/fixtures/claude-*/**` (replays only).
- **Do not touch.** `drivers/mod.rs`, `drivers/claude/factory.rs` (3.2), `docs/drivers.md` (new facts go into the PR description).
- **Acceptance.** Replay tests from the 0.2 recordings and the M0 fixtures: a steer at a tool boundary (one `TurnCompleted` with both inputs); a held steer (a second turn); two steers; an interrupt with a held steer (`InputsCancelled`, then the stopped `TurnCompleted`); the replay of `turn-control/steer-l1` (2.1.341): `InputsCancelled` for the waiting steer only, and the two started steers in the `inputs` of the stopped `TurnCompleted`, although each gets `cancelled`; a steer with no running turn and in a turn of the CLI (`NotSteerable`, nothing written); a steer during `/compact` (`NotSteerable`). The route: each `account` row of `docs/drivers.md` signal 1 against each expected route (accepted only as 6.4 says: on `ApiKey` only `ANTHROPIC_API_KEY`; `apiKeyHelper`, `tokenSource: "none"`, a token source alone and `bedrock` refused); signal 2 of a turn on each route. A broken model list in the `initialize` reply gives the fallback list with `from_fallback: true`. No log of a steered text above debug.
- **Depends on.** 0.1a, 0.1b, 0.2.
- **Wave 2, size M, high risk. Live: no.**
- **Notes from 0.1b (PR #338).** No change for the driver. `InputsCancelled` reaches `steer::on_input`, which only logs until 3.1.


### 2.3 Codex driver: steer and the route check

- **Goal.** `steer` of the Codex driver (design-m4 7.2, 7.3) and the route check (6.4).
- **Read first.** design-m4 6.4, 7.2, 7.3 (the interrupt rule of #315); design-m3 5.3 (the deny reason steer); design 5.5 (the thread parser, late turns); `docs/drivers.md` "`turn/steer`", "M4 live checks" (0.2).
- **Contract.** `steer` sends `turn/steer` with `expectedTurnId` and `clientUserMessageId` = the input ID (tested by L2, #315), and returns after the write (design-m4 7.2). With no known active turn, or a compaction turn of the driver, it returns `NotSteerable` and writes nothing. An error result (`no active turn`, `expected active turn id`, `activeTurnNotSteerable`, read from `error.data.codexErrorInfo`) gives `InputsCancelled` for the input. The driver matches a `userMessage` item to its steer by `clientId` = the input ID; an item with `clientId: null` is not a steered input. A steered input is in `TurnCompleted.inputs` when its `userMessage` item came before `turn/completed`, also in an interrupted turn ("kept", #315). A steer with no item before `turn/completed` gives `InputsCancelled` before the `TurnCompleted` (design-m4 7.3; not seen on 0.177.4). The M3 deny-reason steer is never an input and never in `inputs`. `Capabilities.steer: true`. The start check accepts `account.type: "apiKey"` only with `Route::ApiKey` (today it always refuses it).
- **Owns.** `drivers/codex/**` except `factory.rs`, `tests/codex_driver.rs`, `tests/fixtures/codex-*/**` (replays only).
- **Do not touch.** `drivers/mod.rs`, `drivers/codex/factory.rs` (3.2), `docs/drivers.md`.
- **Acceptance.** Fixture tests: a steer taken in the turn; two steers; a steer then an interrupt (the item before `turn/completed`: in the `inputs` of the stopped turn; no item: `InputsCancelled`; the replay of `codex-0.177.4/turn-control`); each error of `turn/steer`; a deny reason and a steered input in one turn (the match keeps them apart); a steer on a late turn (design 5.5) is refused. A test reads each request: `turn/steer` always has `expectedTurnId`; never a second `turn/start` while a turn runs. The route: `chatgpt` and `apiKey` against each expected route.
- **Depends on.** 0.1a, 0.1b, 0.2.
- **Wave 2, size M, high risk. Live: no.**
- **Notes from 0.1b (PR #338).** No change for the driver. `InputsCancelled` reaches `steer::on_input`, which only logs until 3.1.


---

## Wave 3

### 3.1 Supervisor: steer

- **Goal.** The rows of design-m4 7.6, the transcript row of 7.7, and the steer text of 7.5.
- **Read first.** design-m4 7 (all), 6.3 (the release and a held steer, 7.8); design 4.2 (the machine, the termination property, the redaction rule); design-m3 6.3, 10.2 (Stop turn); the PR descriptions of 2.2 and 2.3; `docs/drivers.md`, "M4 live checks (#315)".
- **Contract.** `SteerPart` and each row of 7.6 (rows 1 to 22 with 15a, the order rule, the held-steer rule, the time limit of `steer_held`, `want` cleared by `after_step`); `steer::{on_input, on_turn_completed, on_turn_started, after_step}`; `actor::steer::{claim, steer, transcript}`; `render_steer_input` and `templates/steer_input.txt`; the one `FinishInputs` for a turn and its steered inputs; the FakeDriver steer steps of design-m4 15.
- **Owns.** `supervisor/machine/steer.rs`, `supervisor/actor/steer.rs`, the M4 answers in the test module of `supervisor/machine/mod.rs` (the arms of `ClaimUrgent` and `Steer` in `run_choices` and in the model of PR #305, and `m4_input`), `supervisor/turn_input.rs`, `templates/steer_input.txt`, `drivers/fake.rs` and `drivers/fake/tests.rs` (the steer steps), `tests/supervisor_steer.rs`, `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** The wave 0 glue files, the files of 1.3.
- **Acceptance.** One machine test for each row of 7.6, and one for the order rule (a `TurnCompleted` in the event channel during a steer call). With FakeDriver: a steer into a running turn (both inputs `done`, one turn counted); a held steer (a second turn, `BeginTurn` with the steered text); a held steer while the room was paused during the turn (one more turn, then the hold); Stop turn with a held steer (`InputsCancelled`, `pending`, the next turn takes it); Stop turn with a steer that started (`done` with the inputs of the stopped turn: the Codex case of 7.6); a held steer with `release_owed` (no held turn, the input `pending`, `DropDriver`); a held steer that the CLI never starts (rows 21 and 22); an `Urgent` with `release_owed` (no steer); the removal of the member with a held steer (`failed`, no attempt); a steer refused at the end of a turn (`pending`, no attempt); an `Urgent` during a step, in `needs_approval` (the steer follows the answer), in a turn of the CLI (the next turn takes it), in a paused room (no claim); an exit with a steered input (the exit rules). The termination property runs with the new inputs. The reference parser reads the steer text.
- **Depends on.** 2.1; 2.2 and 2.3 for the driver facts; 1.3 (the hooks of `session.rs` and the #307 rows next to the steer rows).
- **Wave 3, size L, high risk. Live: no.**
- **Notes from 0.1b (PR #338).**
  - `SteerPart.start_limit` is `Limits::start` (from `MachineSetup.start_limit`). The machine has no clock: `steer_held` is a `bool`, and the limit is `WakeAt { at: None, after: start_limit }`. `WakeAt` is the one wake timer of the actor: a new one replaces the timer of a hold.
  - `steer::on_turn_completed` runs only for a turn that the machine started and that `end_cli_turn` or `end_tentative_turn` did not end. Its `finish` is used only for a delivery turn (not a first turn, not a handoff turn). In the path "the `TurnCompleted` does not list its input", the glue finishes the steered inputs of `finish` as `done` with no turn ID, apart from the counted retry of the turn input.
  - `after_step` also runs in the step in which the gate of 1.3 dropped the driver.
  - `actor::steer::claim` answers `UrgentClaimed(None)` and `steer` answers `Steered(Err(Unsupported))` today.
  - The termination property and the model of PR #305 in the test module of `machine/mod.rs` give `Urgent` and `InputsCancelled` and answer `ClaimUrgent` with no batch and `Steer` with `NotSteerable`. Add urgent batches, accepted steers, held steers and the timer of `steer_held` there (the M4 answers in "Owns").
  - `STUBS_M4_324` stays empty.
- **Notes from 2.2 (PR #343, the review "What issue 3.1 must know").**
  - After a `TurnCompleted` (each stop reason, also `Failed` and `Interrupted`) a steered input can be in none of its `inputs` and in no `InputsCancelled`: it is held (row 15), or the process is going away. At an `Exited`, each steered input that did not end is in no event: return it with no attempt. Example: a lost line gives `Error OutputLost`, `TurnCompleted Failed [prompt, started steers]`, `Exited`; the waiting steer is in none of them.
  - `InputsCancelled` comes just before the `TurnCompleted` of a running turn, or with no running turn (a held steer, rows 17, 18, 21). It can also come after the `TurnCompleted` of the stopped turn (the interrupt reply or the `cancelled` line comes after the `result`; design-m4 7.2): the machine must take row 15 and then row 17.
  - The turn of a held steer comes only as `TurnStarted` with a new ID; no `prompt` returns that ID. It has its own `system/init` check, so it can fail as each turn.
  - While a steer is held, `prompt`, `compact`, `set_model` and `set_permission_preset` return `TurnRunning` and write nothing, and `steer` returns `NotSteerable("no turn runs")`.
  - `interrupt` with a held steer writes the request. The CLI answer in this state is not tested live (`docs/drivers.md`, "Not tested on 2.1.341"): keep the second time limit of row 22.
  - After an `interrupt` or a `DenyAndStop` answer, `steer` returns `NotSteerable("the turn is ending")` until the turn ends or the next prompt. A stop that comes too late (the `result` was already written) does not stop a held steer: its turn runs.
  - `steer` can also return `Exited` (the process is gone, or the stdin pipe broke), `NoSession`, and `Timeout` (the line is in the write queue; the driver stops the process, and `Exited` ends the input). A text that starts with `/` is `NotSteerable` (the text of 7.5 starts with `[marker`, so it does not occur).
  - The driver does not refuse a steer while a permission request is open, or during a compaction that the CLI starts inside a turn. The supervisor must keep the rule of 7.2.
  - A turn that the CLI started by itself, and that later took the written prompt (#201), stays not steerable until its end.
  - Known limit (design-m4 7.3): a lost `started` line together with a lost `result` leaves a steer "held" that the model already got; row 22 returns it, and the model gets it two times.
- **Notes from 2.1 (PR #342).**
  - Use a new input ID for each `ClaimUrgent`. `claim_urgent` removes the `input_revs` entry of its input ID; with the ID of the turn input, the revisions of the turn would be lost.
  - Finish a steered input that did not run (rows 9, 11, 17, 22) with **no turn ID**. `finish_inputs` of the store sets `turns.counted = 0` for a `Retry { count_attempt: false }` with a turn ID, and the running turn would drop out of the turn rate.
  - Finish the turn input and its steered inputs in one `FinishInputs` with the turn ID: one count. Two calls with a turn ID count two turns.
  - `claim_urgent` gives `Claim::Nothing` for a paused or closed room and for a removed member, and `MemberNotFound` after a delete of the room.
  - The hub sends `urgent` only at the post. After Resume of a paused room, and after the return of a dropped claim, the member gets only `wake`. If the member runs a turn then, the urgent delivery waits for its next turn unless the machine keeps `want`.
  - The deliveries of a held steer keep the member in `turn_slots` until the held turn ends (design-m4 7.6 now says so).
- **Notes from 2.3 (PR #344, the review "For issue 3.1").**
  - A Codex steer that returned `Ok` ends in the `inputs` of the `TurnCompleted` of its turn, or in an `InputsCancelled` before that `TurnCompleted`. Row 15 of 7.6 never comes from Codex. This also holds at a forced end (a process exit, a turn message that the driver cannot read).
  - `InputsCancelled` can come at any time after the `Ok` (an error answer of Codex), and can hold more than one input (the end of the turn).
  - A stopped turn (`Interrupted`) can list a steered input in `inputs` (the item came first): that delivery is `done`. A turn that ended `Failed` after a queue overflow can list it too: the M1 rules then count an attempt for it.
  - A cancelled input can still be in the Codex thread (the item came after `turn/completed`). The agent can then see the text two times. The design accepts a duplicate and never a loss.
  - Never use one input ID for two steers. Make a new ID for each claim, as row 1 says. (The driver cancels a late error only in the turn and on the thread of its steer, but do not depend on that.)
  - `NotSteerable` has more causes than the contract text: a turn with no `turn/started` yet, a turn of the CLI, a turn that got `turn/interrupt` (also from a queue overflow, which the supervisor does not see), a repeated input ID, more than 64 waiting steers.
  - `steer` returns `Exited` in two cases: the write failed (no event for the input, row 13), and the process already ended (the `Exited` event is already in the queue). It can also return `Protocol` (a call after a dropped call, after shutdown, or a member that left). Rows 10 to 13 of 7.6 name no row for `Protocol`: the machine needs one (return the input with no attempt). See the note under the table of 7.6.
- **Notes from 1.3 (PR #341).**
  - The gate checks `call`, `launch`, `turn` and `cli_turn` only. It does not know `SteerPart`. With "steer held" it drops the driver: give the `FinishInputs` of the held input before that (row 15a), and make "can steer" false with `SessionPart::release_owed()`.
  - A `ClaimUrgent` can be in flight when the gate drops the driver at the end of a turn. Its `UrgentClaimed` then comes in `starting`: return the batch with no attempt (row 9), and never give `Steer` there.
  - `steer::after_step` also runs in the step of the gate. It must give no `ClaimUrgent` in `starting`.
  - After #307 a member can be `compacting` or `running` with `cli_turn` set and no `turn`. That is row 3 (no steer).

### 3.2 Provider detection and the API-key route

- **Goal.** Design-m4 section 6: `source`, `route`, the route procedure with the opt-in, the keyed environment, the credential mapping, the release calls, the CLI path commands; and the live check L5.
- **Read first.** design-m4 6, 9 (the Providers row), 15.3 (L5), 18 (decisions 1, 3, 10); design 6; PRD 5 (b) to (e); `docs/drivers.md` "Credential states (owner requirement)", "Variables to remove", "Subscription route (#32)", "Claude Code: a stray key and other route changes".
- **Contract.** `ReadyProvider { env, route, … }` filled by the five steps of 6.3 (a key from a Claude settings file is `OtherCredential`; step 5 only with a key variable in the probe result); `key_variables` of each factory (Claude: `ANTHROPIC_API_KEY` only; Codex: none); `credential_from_status` with `OtherCredential` (6.3); `ProviderSettings` read at each `ready` and `refresh`; `set_provider_settings` calls `release_key_route` when an opt-in goes off and returns after it; `list_providers { refresh: true }` calls `release_key_route` for a provider whose login is back; the bounded "Check again" (a click during a check joins it); `choose_cli_path` (the core opens the panel, checks the file, writes `cli.path.<id>`, refreshes) and `clear_cli_path`; `get_provider_settings`.
- **Build.** Also the group `l5` of `tests/live_m4_checks.rs` (design-m4 15.3, L5): it reads the key only from the environment of the run, never prints, logs or writes it or any environment value, uses new empty `CLAUDE_CONFIG_DIR` and `CODEX_HOME` folders, and deletes them after the run. The owner runs it. It includes the Codex login step of L5 (does the shared process see a new login?). If it does not, this issue restarts the shared Codex process when the Codex login comes back (`drivers/codex/factory.rs`, design-m4 6.3).
- **Owns.** `cli_env/**`, `drivers/{claude,codex}/factory.rs`, `commands/providers.rs`, `tests/provider_route.rs`, `tests/live_m4_checks.rs` (the group `l5`), `docs/drivers.md` (the L5 result in "M4 live checks").
- **Do not touch.** `drivers/mod.rs`, the driver files of 2.2 and 2.3, the supervisor.
- **Acceptance.** Stand-in CLIs (shell scripts that print the status JSON of each case) for each branch of 6.3: subscription; login needed with the opt-in off (the error names the setting); the opt-in on with a key in the probe result (route `ApiKey`, the keyed environment holds only `ANTHROPIC_API_KEY` of that provider, the other provider's environment holds none); the opt-in on with no key (`NoCredential`); `OtherCredential` (a helper, a token) refused also with the opt-in on; a key from a Claude settings file (the stripped check gives `ApiKey`) refused also with the opt-in on and with no key variable; a stored Codex key with the opt-in on and off. `Debug` of each environment holds no name and no value. The opt-in off calls the release and returns after it (a test with the supervisor of 0.1b and 1.3). A configured path that is not executable is refused. A test that no command accepts a path argument. **Merge condition: the owner ran L5**, and its result is in `docs/drivers.md`; if the signals differ from 6.3, the PR changes 6.3 and the driver checks first (with the orchestrator).
- **Depends on.** 1.1 (the names and texts), 1.3 (the release), 2.2 and 2.3 (the route checks of the drivers). Merge after 1.1: both edit `cli_env/service.rs` in different functions.
- **Wave 3, size M, high risk (money). Live: L5 by the owner (2 turns on the owner's key).**
- **Notes from 0.1b (PR #338).**
  - `release_key_route` answers `SupervisorError::Timeout(n)`, the error kind `unavailable`: the command writes its own text (6.3).
  - An actor that starts after the call gets no command. So write the setting before the call, and make `ready()` read it at each start.
  - `get_provider_settings` is built; a stored value that does not parse reads as "off".
  - A command that opens a panel can take an `AppHandle`. The tests of `ipc.rs` call each command only with a failed startup (`valid_args`).
  - Empty `STUBS_M4_325` when the three stubs are built.
- **Notes from 2.2 (PR #343).**
  - `KEY_SOURCE` (`ANTHROPIC_API_KEY`) is in `drivers/claude/parser.rs`. `route_from_account(account, expected)` and the check of each turn compare with `DriverContext.route`; `factory.rs` (`KEY_VARIABLES`, `credential_from_status`) is not changed by 2.2.
  - On the key route, no credential at the start (`tokenSource: "none"`) is `StartCheck::Route` with the text "the CLI has no credential", not `LoginNeeded`. On the subscription route it stays `LoginNeeded`.
  - A real key turn is still not tested (L5).
- **Notes from 2.3 (PR #344, the review "For issue 3.2").**
  - `drivers/codex/factory.rs` now passes `ctx.route` to `CodexDriver::new` (one line of PR #344 in a file of 3.2; the orchestrator accepted it).
  - The start check accepts `apiKey` only on `Route::ApiKey` and `chatgpt` only on `Route::Subscription`. A mismatch is `StartCheck::Route` with a fixed text. For `ApiKey` expected and `chatgpt` read, the text is "Retry the agent", and the next `ready()` must then give `Subscription`.
  - The thread check `modelProvider == "openai"` now applies on both routes. A real turn on a stored key is not tested (L5).
  - The driver reads `account/read` at each start and resume and keeps no result. Whether a running `app-server` reads a changed login is still "not tested": L5 and the restart in the factory stay with 3.2.
- **Notes from 3.3 (PR #345).**
  - Add `source` (the source of the path: configured, override variable, probe `PATH`, fallback list) to the INFO line "a provider is checked" in `cli_env/service.rs`. Do not add the path at the info level: it stays in the DEBUG line "the CLI of a provider is found". Then F1 (if it runs after this merge) and L3 can show the source of the path from a Finder start (#33).
  - The README section "Install" describes only what is built. When this issue builds the API-key opt-in, add its paragraph to "What you need" in `README.md` (a glue change; list it at the top of the PR): the setting is off by default; the app uses the key only while the provider has no subscription login; after a new login the agents go back to the subscription only at a refresh, that is, after "Check again" in Settings, Providers or a restart of the app (6.3, "The login comes back"). Also add the configured CLI path ("Choose CLI…") to the discovery order of the README.
- **Notes from 1.3 (PR #341).**
  - The new launch of the gate calls `ProviderService::ready` in the same step as the drop, before the command refreshes the statuses. So `ready` must read `api_key_fallback` at the time of the call, and the command must write the setting before it calls `release_key_route`. If `ready` uses a route from before the write, the member comes back on the key with no flag, and the machine cannot see it.
  - The answer of an actor waits for the shutdown of its old driver (the limit `driver_shutdown`). The limit of the fan-out is `Limits::start`. A slow shutdown can thus give `Timeout(n)` although the driver goes.
  - When the command returns, a turn that started before it can still run on the key. That member drops its driver at the end of the turn. The statuses that the command returns can still show it.
  - With the opt-in off, the new launch gives `ProviderFailed`: the member is in `error` (login needed or no subscription), its deliveries stay `pending`, and its status keeps the route `ApiKey` until the next `SessionReady`.
  - The release at each refresh for a provider on `Subscription` does not touch a driver on `Subscription`. A launch in flight gets the flag and clears it at `SessionReady { Subscription }` with no drop.
  - A release during a launch that comes on the key gives `RouteChanged(ApiKey)`, then `RouteChanged(Subscription)` at the new launch, also when the key driver ran no turn (design-m4 6.3). A test of 3.2 sees both events.

### 3.3 Release build, workflow and README install; owner step F1

- **Goal.** Design-m4 section 11.1 to 11.3, and the first Finder run of a release build (F1).
- **Read first.** design-m4 11, 12, 18 (decisions 2 and 11); `docs/reference/vibe-code/app.md` sections 7 and 8, "Warnings"; `docs/drivers.md` "Agent CLIs from a Finder-launched app (#33)", "macOS permission prompts"; `.github/workflows/ci.yml`.
- **Contract.** `pnpm release:mac`; `release.yml` (tag and `workflow_dispatch`; job permission `contents: write` only; each action pinned to a commit SHA; `check:ci`; build; ad-hoc signature, with the Developer ID path only when the secrets exist and never an empty secret exported; the smoke test of 11.3 with `SIGTERM` to the pid; a draft release with the DMG and `SHA256SUMS`); the version check of the tag; the README sections "Install" (with the ad-hoc first start, the folder prompts after an update, the debug log note).
- **Owns.** `.github/workflows/release.yml`, `package.json` (scripts only), `src-tauri/tauri.conf.json` (the `bundle` section only), `README.md`, `scripts/release-smoke.mjs` (new).
- **Do not touch.** `ci.yml` (it stays as it is), product code, `docs/drivers.md` (3.2 owns it in wave 3; F1 goes into the PR description and a comment on #33, and 6.1 copies it).
- **Acceptance.** `workflow_dispatch` works only for a file on `develop`, so the PR adds a temporary `push` trigger for its own branch, runs the job one time (the DMG with an ad-hoc signature; the smoke test finds the ready line in the temporary data directory and leaves no process; the draft release has the two files), and removes the trigger in its last commit. Delete the test draft after the check. `pnpm bundle` and CI do not change. No signing secret is set. **F1 (owner step):** the owner downloads the DMG of the test draft in the browser, drags the app to Applications, double-clicks it, uses "Open Anyway", and sends the scrubbed lines "a provider is checked" and "data directory". A failure is a bug of this issue or of `cli_env`.
- **Depends on.** 1.2 (the ready line in the log file).
- **Wave 3, size M. Live: no. Owner: F1 (no turn, about 10 minutes).**

---

## Wave 4

### 4.1 Export (full transcripts), the data commands and the delete command

- **Goal.** Design-m4 section 8 (export, the warning, the delete command) and the Data commands of 9.
- **Read first.** design-m4 4.2, 6.5, 8, 9 (Data row), 18 (decisions 5 and 7); PRD 11.8, 12; `docs/drivers.md` "Never log".
- **Contract.** `room_export` (one read transaction) and `room_transcript_page`; `export/{mod,markdown,json}.rs` with the transcripts; `export_room` with the Rust save panel and `export_room_to`; `delete_room` command: `forget_room`, then `HubCommand::DeleteRoom`, then the scratch folders; `get_data_info`; `reveal_data_dir` with the Rust side of the opener plugin; the README paragraph "Export a room" with the warning of 8.2.
- **Owns.** `export/**`, `store/read.rs` (`room_export`, `room_transcript_page` only), `commands/data.rs`, `tests/export.rs`, `README.md` (the Export paragraph only).
- **Do not touch.** `store/hub.rs` (2.1), `hub/**`, `supervisor/**`.
- **Acceptance.** Tests: each part of 8.1 in both formats, also the transcripts with each turn event kind; the output has no `tokenHash`, no session ID, no vendor session ID, no approval `input_json` (a test puts a marker text in each and searches the output); the fence rule with a body and a tool input that hold three and four backticks; the quoting of names; an empty room; a removed member; more turns than one page; the atomic write (a failed write leaves no partial file); the file mode 0600. `export_room` with a cancelled panel returns `null` (a stand-in panel). `delete_room` of a closed room removes the scratch folders and calls `forget_room` before the hub. No command takes a path.
- **Depends on.** 2.1.
- **Wave 4, size M. Live: no.**
- **Notes from 0.1b (PR #338).** `Core::data_dir()` gives the data directory (`None` in tests of the commands that build a core with no data directory); the scratch folder of a member is `data_dir/SCRATCH_DIR/<member id>`. `forget_room` aborts a stuck actor at `Limits::shutdown`; its deliveries can stay `in_turn` until the next start of the app (8.3). Empty `STUBS_M4_327` when the stubs are built.
- **Notes from 2.1 (PR #342).**
  - `HubHandle::delete_room` gives `DeletedRoom { members, worktrees }`: each member in join order, also removed ones and the human; only non-empty worktree paths. A room that is not closed gives `InvalidRoomState`, an unknown room `RoomNotFound`. The command never sees the `Conflict` of the store.
  - After the delete, each hub call for a member of the room gives `MemberNotFound`. The member tokens are in the memory of the bus (`TokenTable`), not in the deleted rows: a token stops working only when its actor revokes it. Check that an actor that `forget_room` aborts at the limit revokes its token (the review of PR #342 did not check it). A call with such a token cannot write (the hub answers `MemberNotFound`), and reads of the store find no row.
  - The delete overwrites the deleted content (`secure_delete`) and checkpoints the WAL file (design-m4 8.3, "What the delete guarantees"). The README text of the delete and the confirmation must not promise more than that list: backups, the log files at debug level, the worktrees, the exported files and the CLI session files are not covered.


### 4.2 Notifications

- **Goal.** Design-m4 section 10.
- **Read first.** design-m4 10, 6.3 (`RouteChanged`), 18 (decision 6); PRD 7.5, 11.8; `events.rs`.
- **Contract.** `notify::Notifier` (an `EventSink` that passes each event on), `rules::decide` with its state, the name read from the `Store` in a task of the notifier, `desktop.rs` with the Rust side of the notification plugin and the focus check of the main window; the commands of the notify area; the five toggles.
- **Owns.** `notify/**`, `commands/notify.rs`, `tests/notify.rs`, `state.rs` (the wrap of the event sink and the `with_notices` call only: `state::start` makes `TauriSink::new(app.clone())` and opens the `Store`).
- **Do not touch.** `events.rs`, `hub/**`, `supervisor/**`.
- **Acceptance.** Tests of `rules::decide` for each trigger and each toggle (also `RouteChanged` to `ApiKey`); no notice while focused (except the test notice); the merge in 10 s; the names come from the store, and a deleted room gives no notice; the text of each notice holds no body, path or input (a test posts a body with a marker text and searches each notice); `emit` never waits for the store. The desktop call is behind a trait, and the tests use a recording stand-in.
- **Depends on.** 0.1a, 0.1b; 1.3 (`RouteChanged` events).
- **Wave 4, size M. Live: no (L3 looks at a real notice).**
- **Notes from 0.1b (PR #338).** `notify/mod.rs` exists with the trait `Notices` (`send_test`), `NoNotices` and `NotifyError`. `send_test_notification` calls `Core::notices()`. Build the notifier, and give it to the core with `CoreParts::with_notices` in `state::start` (one more line of `state.rs` next to the wrap of the event sink). `notify` is in `PROVIDER_FREE` of `tests/architecture.rs`. Empty `STUBS_M4_328` when the command is built.

### 4.3 UI: Urgent toggle, transcript row, catalog texts, role default fill, room actions, #293 UI items

- **Goal.** The UI of design-m4 5.5, 6.3 (`RouteChanged` line, `OtherCredential` text), 7.1, 7.7, 8.2, 8.3, the role default fill of 9, and the UI items of 13.3.
- **Read first.** design-m4 5.5, 6.3, 7.1, 7.7, 8.2, 8.3, 9, 13.3, 14.3; design-m3 13.4, 13.5.
- **Contract.** The Urgent toggle and its help (enabled only with a recipient, not `fyi`, a running room); the `steered` row of the drawer ("Urgent message", folded); the agent form texts from `ProviderStatus.texts` (delete the three constants `PRESET_HELP`, `CLAUDE_SETTINGS_HELP`, `CODEX_TRUST_HELP` of `providerText.ts`, which 0.1a copied to the catalog; remove its entry from the allow list of the provider name test; the `OtherCredential` status text); the `fromFallback` note of the model select; the role default fill in `AgentForm` at the choice of a role preset (9); Export (with the warning of 8.2) and Delete room in the room actions (Delete only for a closed room, the confirmation of 8.3 with the worktree paths); the timeline line of `RouteChanged`; the bidi isolation of the working directory and of file paths in the tray; `settingsOf` keeps the prompt and the role as typed.
- **Owns.** `src/features/{composer,transcript,agentForm,roomSettings,approvals,timeline}/**`.
- **Do not touch.** `src/state/**`, `src/core/**`, `src/features/settings/**`, `src/features/wizard/**`, `src/features/members/**`.
- **Acceptance.** Tests: the toggle in each state; the post carries `urgent`; the drawer row; the preset help of each provider from a fake status; the adopt note on the Existing session tab; the fallback note; the role default fills provider, model and effort, and a model that the list lacks falls back with the note; the export warning shows before the panel; Delete hidden for a running room and the confirmation text; the `RouteChanged` line; the tray path with a bidi character shows isolated; the prompt with leading spaces is kept. The provider name test passes with an empty allow list.
- **Depends on.** 3.1, 1.1.
- **Wave 4, size M. Live: no.**
- **Notes from 0.1b (PR #338).** `src/features/roomSettings/RoomActions.tsx` is a stub that renders nothing. `RoomView` mounts it for each room state (also `closed`) with `room`, `members` (also removed ones), `onExport` and `onDelete`, wired to the controller (`RoomActionsProps`, design 14.3). `Composer` gets `roomRunning` (an optional prop now; make it required when you use it).
- **Notes from 2.1 (PR #342).**
  - The refusal texts of an urgent post are in design-m4 7.4 (not the human, room not running, `fyi`, no recipient). The size limits are `MAX_ROLE_CHARS`, `MAX_PROMPT_BYTES`, `MAX_BRIEF_BYTES` and `MAX_KEEP_BYTES` in `hub/validate.rs` if the UI shows them.
  - Edit and `update_room` check a size limit only for a text that changes, so the UI may send an unchanged brief, role or prompt in each patch.
  - The confirmation of Delete room must not promise more than design-m4 8.3, "What the delete guarantees".


---

## Wave 5

### 5.1 UI: the settings groups and the room defaults of the wizard

- **Goal.** The five groups of design-m4 9 and 14.3, and the guardrail fill of a new room.
- **Read first.** design-m4 6, 8.2, 9, 10, 14.3, 18 (decisions 1, 3, 5, 6); PRD 11.8; design-m3 12, 13.5.
- **Contract.** The props of 14.3. Providers: each field of the row, "Check again", Choose CLI and Use automatic, the API-key toggle with the warning "Turns of this provider then use your API key and its billing when the subscription login is not found. When you turn it off, each agent on the key stops at the end of its turn.", the probe warning, the catalog note, the hint to click "Check again" after a new login. Defaults: the role defaults with the model and effort rules of 9. Rooms: the guardrail fields with the ranges of the room settings dialog. Notifications: five toggles and the test button. Data: the paths, Show in Finder, Export with the warning and the receipt path. The wizard fills the guardrails of a new room from the room defaults.
- **Owns.** `src/features/settings/**`, `src/features/wizard/**` (the room defaults fill only).
- **Do not touch.** `src/state/**`, `src/core/**`, `src/features/agentForm/**` (4.3).
- **Acceptance.** Tests for each group: each field, save, the error text of each refused value, a provider in each status (not found, untested version, login needed, other credential, API key route, probe failed), the toggle sends the setting and shows the new statuses, the role default editor, the room defaults reach a new room in the wizard, the export warning and receipt. The provider name test passes.
- **Depends on.** 3.2, 4.1, 4.2.
- **Wave 5, size L. Live: no.**
- **Notes from 0.1b (PR #338).** The controller reads the room defaults at the start of the app and at each resync. `App.tsx` passes `roomDefaults` (`RoomSettings | null`) to the wizard as an optional prop. A failed read of a settings part shows `ReadFailedGroup` with a Try again button on the settings page.
- **Notes from 3.3 (PR #345).** The README section "Install" describes only what is built. When this issue builds the Providers group, update the README paragraphs that 3.2 added (or add them, if 3.2 did not): the names of the toggle and of "Choose CLI…" as the UI shows them, and the step "click Check again after a new login" (a glue change; list it at the top of the PR).

### 5.2 M4 scenario test and property test

- **Goal.** design-m4 15.1 with `FakeProvider`, the real core and the HTTP bus; the new operations of the property test.
- **Read first.** design-m4 15, 15.1; `tests/m3_scenario.rs`; `tests/hub_property.rs`.
- **Owns.** `tests/m4_scenario.rs`, `tests/hub_property.rs`, `tests/common/**`.
- **Do not touch.** Each product file. A product bug found here goes to the issue that owns the file.
- **Acceptance.** Each step of 15.1 (1 to 7) passes and is deterministic (a short repeat run of 10 passes). The property test has the operations of the "Property test" row of section 15; each delivery ends `done` or `failed`; `seq` has no gap.
- **Depends on.** 3.1, 3.2, 4.1, 4.2.
- **Wave 5, size M. Live: no.**

---

## Wave 6

### 6.1 Live test of M4 and the Finder runs L3, L4 (closes #33)

- **Goal.** design-m4 15.2 with the real CLIs, and the owner runs L3 and L4 of 15.3.
- **Read first.** design-m4 11.2 (F0, F1, the scrub), 15.2 to 15.4; `tests/live_m3.rs`, `tests/live_common/`; `docs/drivers.md` "Agent CLIs from a Finder-launched app (#33)", "The M3 live test (#285)", "M4 live checks".
- **Build.** `tests/live_m4.rs` (cap 8 turns). A scrub rule for the path of a throwaway folder in `system/init` and in `thread/list` (13.3). The owner instructions for L3 and L4 in `docs/drivers.md`: download the draft DMG, the double-click, what to look at, which log lines to copy, the room in the Documents folder. The F1 result of 3.3 and the L3, L4 results, scrubbed.
- **Owns.** `tests/live_m4.rs`, `tests/live_common/**`, `docs/drivers.md` (a section "The M4 live test", the F1, L3 and L4 results, the final #33 state), `tests/fixtures/**` (new recordings only), the PRD lines of section 17 item 12 (the #33 state).
- **Do not touch.** Product code.
- **Acceptance.** Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped". With it, each step of 15.2 passes within the cap, also the urgent message on both providers (decision 9); the output folder has `results.md` with the CLI versions and the turn count; fixtures of the Codex output kinds of 13.3 from a thread of the app. L3 (with the approval notification of decision 9) and L4 results recorded from the owner's report. No process left; the CLI settings files unchanged; no bus token in a log or an argument; no personal value in the commit.
- **Depends on.** All earlier waves, a release draft of 3.3, the owner's approval and the owner steps (each at the time of the run).
- **Wave 6, size M. Live: yes (about 6 turns, plus 3 turns in the owner steps).**

### 6.2 PRD 12 review before the release

- **Goal.** One review of the release candidate against PRD 12 and the "Rules the code must keep" of AGENTS.md, by a reviewer that did not write M4 code.
- **Read first.** PRD 12; AGENTS.md "Rules the code must keep"; design-m4 2, 5.1, 6.3, 6.5, 8.1, 10.1, 11, 12.
- **Check.** The CSP of the bundle and `capabilities/main.json` (no dialog, opener, notification or shell permission for the webview); no command that takes a path to write or run; markdown sanitizing (no raw HTML, no remote image, links with a confirmation); the log levels of bodies and tool inputs, also in the log file; the "Never log" outputs absent from the log file and the exports; the export warning; the API-key route only with the opt-in, the release when it goes off, and no key value in a log, a file or a status; the catalog holds no flag and no route variable; the release workflow permissions and pinned actions.
- **Owns.** A review comment on the release PR, and issues for each finding. No code.
- **Acceptance.** Each point has a result. Each P0 or P1 finding has an issue in M4.
- **Depends on.** All.
- **Wave 6, size S. Live: no.**
