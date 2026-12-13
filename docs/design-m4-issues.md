# M4 issue drafts

These are the drafts of the M4 issues of `docs/design-m4.md`, section 19. The orchestrator opens them on GitHub after the owner answers section 18 of that file. Each issue names the design sections that it builds. The rules of `AGENTS.md` and of the coder base apply to each one. A draft overrides the body of an older GitHub issue with the same subject (#231, #307, #311, #33).

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. A change of the wave 0 glue (`supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs`, `hub/actor.rs`, `events.rs`, `command_list.rs`, `commands.rs`, `src/core/**`, `src/state/**`) waits for the orchestrator.
- A contract change goes into `docs/design-m4.md` in the same PR (section 16 of that file).
- Each test uses `FakeDriver`, a stand-in CLI or a stand-in panel. Never run the real `claude` or `codex` CLI unless the issue says "Live: yes" and the owner approved the run. Never read or write the real data directory or `~/Library/Application Support`.
- No provider name in `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`, `catalog/`, `notify/`, `export/`, `src/features/`, `src/state/`.
- The PR says `Closes #N` and cites the PRD and design sections.

If the owner chooses decision 0 (b) (a smaller M4), drop issues 3.3 and 5.3, drop the overlay part of 1.1, the delete part of 2.1 and 3.2, and the role and room defaults of 4.1 (4.1 becomes M).

---

## Wave 0

### 0.1 M4 contracts: types, catalog skeleton, trait, commands, events, stubs, plugins

- **Goal.** Put each M4 contract into the code with stubs, so that the issues of waves 1 to 5 fill only their own files. No M4 behaviour, except the parts named "for real" below.
- **Read first.** design-m4 sections 2, 3, 4, 5.2, 5.4, 6.3, 7.2, 7.4, 7.6, 8.2, 14, 16; design-m3 section 15 ("Adjustments of the contracts issue", the pattern to copy).
- **Contract.**
  - `model/`: the types of design-m4 3.1 and 3.2 with ts-rs derives and `serde(default)` for each new field; `pnpm bindings`.
  - `catalog/`: the types and `builtin()` and `load()` of 5.2 **for real**, with `src-tauri/providers.json` holding the facts that `ProviderDescriptor` holds today (names, executable names, login commands), `TESTED_VERSIONS` of both parsers (moved), the M3 texts of `providerText.ts` (moved, word for word), and an empty `fallbackModels`. The overlay reader of 5.3 is a stub that gives `OverlayState::Absent`. The parser tests that read `TESTED_VERSIONS` read the catalog.
  - `drivers/mod.rs`: `ProviderDescriptor` without the data fields and with `key_variables` (empty in both drivers for now); `DriverContext.route`; `DriverEvent::InputsCancelled`; `DriverError::NotSteerable`. The factories take their `ProviderEntry`, and the Claude factory hands `fallback_models` to the driver constructor (a field, unused until 1.2). `cli_env` reads the names from the catalog. `FakeDriver` compiles with the new fields.
  - `lib.rs`: load the catalog; register `tauri-plugin-dialog`, `tauri-plugin-opener` and `tauri-plugin-notification` (Rust side only; `capabilities/main.json` does not change). Add the three crates and the npm packages only if the Rust side needs them (it does not: no npm package). Check the current versions; keep each Tauri crate on the minor of `tauri` (the comment in `Cargo.toml`). Run `pnpm bundle` and the Linux build.
  - `hub/`: `HubCommand::ClaimUrgent`, `DeleteRoom` with the dispatch in `actor.rs` and stubs in `hub/members.rs` (`NotImplemented`); `SupervisorLink::urgent`, `forget_room` (the supervisor handle forwards them; `forget_room` stub returns `Ok`).
  - `supervisor/`: the hook files `machine/steer.rs` and `actor/steer.rs` with `SteerPart`, the inputs and effects of 7.6 (redacted `Debug`), the dispatch in `machine/mod.rs` and `actor/mod.rs`, `MemberCommand::Urgent`. Each hook is a stub that does nothing (the M3 behaviour: no steer). `Effect::DropHandoffNote` with a stub hook in `machine/session.rs`.
  - `store/`: each signature of 4.2 and 4.3 as a stub that returns `StoreError::NotImplemented`, except the settings keys of 4.3, which are **for real** (they are small and each later issue reads them).
  - Commands of 14.1: `command_list.rs`, new areas `data.rs` and `notify.rs`, the changed `providers.rs`, `settings.rs`, `rooms.rs`. Each command is a thin call; the stubs return `NotImplemented`. `MessageDraft.urgent` reaches the hub (the hub ignores it until 2.1). `list_models` returns `ModelList` with `from_fallback: false`.
  - `events.rs` and `src/core/events.ts`: `room://deleted`. `src/core/commands.ts`: each new command.
  - `src/state/`: the controller calls of each new command, the reducer case of `room://deleted`, the provider settings, the notification settings, the room defaults and the data info in `UiState`. `src/features/settings/`: split `SettingsPage.tsx` into one file for each group of 14.3 (the M3 group moves with no change; the new groups render "not built yet").
  - `tests/architecture.rs`: no provider name in `catalog/`, `notify/`, `export/`; `store/hub.rs` may `DELETE` from the supervisor tables (only `delete_room`). `tests/m1_scenario.rs`: the stub list of each later issue in its own `const` (`STUBS_M4_<issue>`).
  - The frontend test of design-m4 5.5 (provider names in `src/features/` and `src/state/`), with an allow list that names `providerText.ts` until issue 4.2 empties it.
- **Owns.** `src-tauri/providers.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `src-tauri/src/{lib.rs,events.rs,command_list.rs,commands.rs}`, `model/**`, `catalog/**`, `cli_env/**` (the catalog names only), `store/{mod.rs,settings.rs}` and the signatures in `store/{hub.rs,read.rs,supervisor.rs}`, `drivers/mod.rs`, `drivers/{claude,codex}/{factory.rs,parser.rs}` (the descriptor and the `TESTED_VERSIONS` move only), `drivers/claude/driver.rs` (the constructor field only), `drivers/fake.rs` (fields only), `supervisor/**` (dispatch and stubs), `hub/{mod.rs,actor.rs,members.rs}`, `commands/**` (thin), `tests/architecture.rs`, `tests/m1_scenario.rs`, `src/core/**`, `src/state/**`, `src/features/settings/**` (the split), `src/bindings/**`, `docs/design-m4.md`.
- **Do not touch.** `docs/drivers.md`, the PRD, `AGENTS.md`.
- **Acceptance.** `pnpm check` passes; `pnpm bundle` passes; CI passes on Linux. Each M1 to M3 test passes with no change of its assertions. The bindings test sees one file for each new type. The catalog test: the built-in file parses, each factory has an entry and each entry a factory. The UI shows the same preset texts as before (a UI test compares them with the M3 texts). Each stub returns `NotImplemented` or the M3 behaviour.
- **Depends on.** The owner's answers to design-m4 section 18.
- **Wave 0, size L, high risk. Live: no.**

### 0.2 Live checks L1 and L2 (steer)

- **Goal.** Replace each "not tested" of design-m4 7.3 that the steer code depends on with a tested answer, on the current CLI versions.
- **Read first.** design-m4 7.2, 7.3, 15.3; `docs/drivers.md` "Turn control (#5)" (Steer, Interrupt while a user message waits), "Turn control (#10)" (`turn/steer`), "M3 live checks (#271)"; `tests/live_m3_checks.rs` (the pattern).
- **Contract.** None. A result that differs from 7.3 goes into the PR description as a proposed design change.
- **Build.** `tests/live_m4_checks.rs` with the groups `l1` and `l2` (the variable `AICHATROOMS_LIVE_M4_GROUPS`, the rules of `live_common::groups`), a turn cap of 7 and 1 compaction step. It writes the steer lines raw where the M3 drivers do not have `steer` yet.
- **Owns.** `tests/live_m4_checks.rs`, `docs/drivers.md` (a new section "M4 live checks"), `tests/fixtures/claude-2.1.341/turn-control/**`, `tests/fixtures/codex-0.177.4/turn-control/**` (new recordings only, scrubbed).
- **Do not touch.** Product code, the design files.
- **Acceptance.** L1 records: the `command_lifecycle` lines and the `result` of a steer at a tool boundary; two steers in one turn; a held steer (new `system/init` with `user_message_uuids`); an interrupt with `cancel_queued` and a held steer (`cancelled`). L2 records: whether the `userMessage` item carries `clientUserMessageId`; two steers in one turn; a steer then `turn/interrupt` before the step ends (the `thread/read` items, and whether the next turn sees the text); the error of a steer during `thread/compact/start`. Each with the CLI version, the turn count and "Not tested" for what stays open. No process left; the CLI settings files unchanged; no personal data in the commit.
- **Depends on.** The owner's approval of about 6 real turns and 1 compaction step.
- **Wave 0, size M. Live: yes.**

### 0.3 PRD, AGENTS.md and epic changes; the sort of #293

- **Goal.** The PRD changes of design-m4 section 17 with the answers of section 18, the `AGENTS.md` lines for M4, the new text of epic #30, and the sort of #293.
- **Read first.** design-m4 sections 1, 2, 13, 17, 18.
- **Contract.** Each row of section 17. `AGENTS.md`: "Current state" (M3 complete, M4 design), `MACHINE_PROPERTY_CASES`, the new module rules (no provider name in `catalog/`, `notify/`, `export/`; no command takes a path from the UI to write or to run), the API-key opt-in rule replacing "An API key is the fallback only when …" with the decision 1 text, the live test commands of `live_m4_checks` and `live_m4`. `docs/drivers.md`: one line for #307 P3 (design-m4 13.2). Epic #30: the scope of section 1. #293: for each item of design-m4 13.3, check on `develop` that the "close" items are done; open one issue "Follow-ups after v1" in the next milestone with the "later" items; close #293 with a comment that lists where each item went.
- **Owns.** The PRD, `AGENTS.md`, `docs/drivers.md` (the #307 line only), the GitHub text of #30, #293 and the new follow-up issue.
- **Acceptance.** The PRD test (the card text) passes. Each changed PRD section names its design section. The epic names no deferred item as M4 scope.
- **Depends on.** The owner's answers to section 18.
- **Wave 0, size S. Live: no.**

---

## Wave 1

### 1.1 Provider catalog: `providers.json`, overlay, texts, version check

- **Goal.** Design-m4 section 5 complete: the user file, the fallback models, the texts in `ProviderStatus`, and `version_tested`.
- **Read first.** design-m4 5, 6.2 (the version row), 14; PRD 6.3, 14; `docs/drivers.md` "The `initialize` control request and the model list".
- **Contract.** `catalog::load` with the overlay rules of 5.3; `OverlayState` and `catalog_note`; the fallback model list of the Claude entry (the aliases of decision 4); `ModelList.from_fallback`; `version_tested`.
- **Build.** `catalog/overlay.rs`; the fallback model list of the Claude entry in `providers.json`. In `cli_env/service.rs`: only the `version_tested`, `texts` and `catalog_note` fill of each status (one function; 2.2 owns the rest of the file in wave 2). The Claude driver uses the list in issue 1.2: wave 0 already hands the list from the factory to the driver.
- **Owns.** `catalog/**`, `src-tauri/providers.json`, `cli_env/service.rs` (the fill function only), `tests/catalog.rs`.
- **Do not touch.** Each file under `drivers/`, the route code (2.2).
- **Acceptance.** Tests for each overlay rule of 5.3 (ignored with each reason, applied, absent; the app never writes the file: a test checks the size and mtime of a given file); `version_tested` for a tested, an untested and a missing version text; each text over the limit refused in the built-in file test; the overlay fallback list reaches the factory input.
- **Depends on.** 0.1.
- **Wave 1, size M. Live: no.**

### 1.2 Claude driver: steer and the route check

- **Goal.** `steer` of the Claude driver (design-m4 7.2, 7.3) and the route check with `DriverContext.route` (6.4).
- **Read first.** design-m4 6.4, 7.2, 7.3; design 5.4 (the Claude parser, the steered inputs, #195, #201); `docs/drivers.md` "Steer", "Interrupt while a user message waits", "M4 live checks" (0.2), "Subscription route details (#32)"; `docs/reference/vibe-code/claude-code.md`.
- **Contract.** `steer` writes the user line with the input `uuid` (never `priority`), calls `StreamParser::on_steer`, and returns after the write. `NotSteerable` when no turn runs, during a slash command step, or when a turn is ending. `InputsCancelled` for each `cancelled` steered input. A held steer gets `TurnStarted` with a new ID. `Capabilities.steer: true`. The route check accepts `Route::ApiKey` only when `DriverContext.route` is `ApiKey`. `list_models` returns the fallback list of the catalog (`from_fallback: true`) when the `initialize` model list cannot be read (design-m4 5.2, 5.4).
- **Owns.** `drivers/claude/**` except `factory.rs`, `tests/claude_driver.rs`, `tests/fixtures/claude-*/**` (replays only).
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (new facts go into the PR description).
- **Acceptance.** Replay tests from the 0.2 recordings and the M0 fixtures: a steer at a tool boundary (one `TurnCompleted` with both inputs); a held steer (a second turn); two steers; an interrupt with a held steer (`InputsCancelled`, then the stopped `TurnCompleted`); a steer with no running turn (`NotSteerable`, nothing written); a steer during `/compact` (`NotSteerable`). The route check: subscription expected and a key source seen fails; `ApiKey` expected and seen passes. A broken model list in the `initialize` reply gives the fallback list with `from_fallback: true`. No log of a steered text above debug.
- **Depends on.** 0.1, 0.2.
- **Wave 1, size M, high risk. Live: no.**

### 1.3 Codex driver: steer and the route check

- **Goal.** `steer` of the Codex driver (design-m4 7.2, 7.3) and the route check (6.4).
- **Read first.** design-m4 6.4, 7.2, 7.3; design-m3 5.3 (the deny reason steer); design 5.5 (the thread parser, late turns); `docs/drivers.md` "`turn/steer`", "M4 live checks" (0.2).
- **Contract.** `steer` sends `turn/steer` with `expectedTurnId` and (when L2 confirms it) `clientUserMessageId` = the input ID, and returns after the write (design-m4 7.2). With no known active turn, or a compaction turn of the driver, it returns `NotSteerable` and writes nothing. An error result (`no active turn`, `expected active turn id`, `activeTurnNotSteerable`) gives `InputsCancelled` for the input. A steered input is in `TurnCompleted.inputs` when its `userMessage` item came in the turn; else `InputsCancelled` before `turn/completed` is reported. The M3 deny-reason steer is never an input and never in `inputs`. `Capabilities.steer: true`. The route check accepts `account.type: "apiKey"` only with `Route::ApiKey`.
- **Owns.** `drivers/codex/**` except `factory.rs`, `tests/codex_driver.rs`, `tests/fixtures/codex-*/**` (replays only).
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md`.
- **Acceptance.** Fixture tests: a steer taken in the turn; two steers; a steer then an interrupt (the L2 answer); each error of `turn/steer`; a deny reason and a steered input in one turn (the match keeps them apart); a steer on a late turn (design 5.5) is refused. A test reads each request: `turn/steer` always has `expectedTurnId`; never a second `turn/start` while a turn runs.
- **Depends on.** 0.1, 0.2.
- **Wave 1, size M, high risk. Live: no.**

---

## Wave 2

### 2.1 Hub and store: urgent posts and claims, delete room, size limits

- **Goal.** The hub side of design-m4 7.4 and 8.3, and the size limits of 13.3.
- **Read first.** design-m4 4.2, 7.4, 8.3, 13.3; design 3.3 (claims); design-m2 5 (routing), 7.1 (revisions); PRD 7.2, 7.4, 7.5.
- **Contract.** The urgent refusals; `SupervisorLink::urgent` after `wake`; `claim_urgent_deliveries` (only urgent, `pending`, the size limit, no turn limit, nothing in a paused room); the batch with no revision parts; `DeleteRoom` (closed only, `forget_room` first, one transaction, `room://deleted`); `delete_room` deletes each row of the room in each table, keeps open `child_processes` rows; the size limits in `validate.rs` and in the commands of the compaction keep text.
- **Owns.** `hub/routing.rs`, `hub/members.rs`, `hub/validate.rs`, `store/hub.rs`, `commands/rooms.rs`, `commands/context.rs` (the keep text limit only), `tests/hub_urgent.rs`, `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** `hub/actor.rs`, `supervisor/**`.
- **Acceptance.** One test through the real hub for each refusal of 7.4; the urgent claim takes only urgent deliveries and leaves the others `pending`; a paused room gives nothing; `finish_revs` writes nothing for the batch; a delete of a running room is refused; after a delete no row of the room is left (a test counts each table); a second room is unchanged; each size limit at its limit and one over it.
- **Depends on.** 0.1.
- **Wave 2, size M. Live: no.**

### 2.2 Provider detection and the API-key route

- **Goal.** Design-m4 section 6: `source`, `route`, the route procedure with the opt-in, the keyed environment, the CLI path commands.
- **Read first.** design-m4 6, 9 (the Providers row), 18 (decision 1); design 6; PRD 5 (b) to (e); `docs/drivers.md` "Credential states (owner requirement)", "Variables to remove", "Claude Code: a stray key and other route changes".
- **Contract.** `ReadyProvider { env, route, … }`; `key_variables` of each factory (Claude: the three key variables; Codex: none); the four steps of 6.3; `ProviderSettings` read at each `ready` and `refresh`; `choose_cli_path` (the core opens the panel, checks the file, writes `cli.path.<id>`, refreshes) and `clear_cli_path`; `get_provider_settings`, `set_provider_settings`.
- **Owns.** `cli_env/**`, `drivers/{claude,codex}/factory.rs`, `commands/providers.rs`, `tests/provider_route.rs`.
- **Do not touch.** `drivers/mod.rs`, the driver files of 1.2 and 1.3.
- **Acceptance.** Stand-in CLIs (shell scripts that print the status JSON of each case) for each branch of 6.3: subscription; login needed with the opt-in off (the error names the setting); the opt-in on with a key in the probe result (route `ApiKey`, the keyed environment holds only the key variables of that provider, the other provider's environment holds none); the opt-in on with no key (`NoCredential`); a stored Codex key. `Debug` of each environment holds no name and no value. A configured path that is not executable is refused. A test that no command accepts a path argument.
- **Depends on.** 1.1 (the names and texts). Merge after 1.1: both edit `cli_env/service.rs` in different functions.
- **Wave 2, size M, high risk (money). Live: no.**

### 2.3 Rotating log files (closes #231)

- **Goal.** Design-m4 section 12.
- **Read first.** design-m4 11.3, 12; `logging.rs`; `data_dir.rs`; PRD 12; `docs/reference/vibe-code/app.md` section 7.
- **Contract.** `logging/rotate.rs`; the file layer in `logging.rs`; `run` resolves the data directory first; the start line and the ready line with the pid.
- **Owns.** `logging.rs`, `logging/**`, `lib.rs` (the logging start only), `state.rs` (the ready line only).
- **Do not touch.** Each other file of the core.
- **Acceptance.** Tests with a temporary folder: rotation at the limit; at most 5 files; the modes 0700 and 0600; a folder that cannot be made turns the layer off with one warning; the M1 capture tests (no environment value, bodies only at debug) also hold for the file content; the `rmcp` cap holds in the file. No new dependency.
- **Depends on.** 0.1.
- **Wave 2, size M. Live: no.**

---

## Wave 3

### 3.1 Supervisor: steer, #307 and #311 (closes #307, #311)

- **Goal.** The rows of design-m4 7.6, the transcript row of 7.7, the steer text of 7.5, and the fixes of 13.1 and 13.2.
- **Read first.** design-m4 7, 13.1, 13.2; design 4.2 (the machine, the termination property, the redaction rule); design-m3 6.3, 10.2 (Stop turn); the PR descriptions of 1.2 and 1.3.
- **Contract.** `SteerPart` and each row of 7.6; `actor::steer::{claim, steer, transcript}`; `render_steer_input` and `templates/steer_input.txt`; `drop_handoff_note` and `DropHandoffNote`; `ready_owed` as a map; the #307 rows in `machine/context.rs` and `machine/session.rs`.
- **Owns.** `supervisor/machine/steer.rs`, `supervisor/actor/steer.rs`, `supervisor/machine/context.rs` (the #307 rows), `supervisor/machine/session.rs` (#307 apply rows, #311), `supervisor/actor/session.rs` (#311), `supervisor/turn_input.rs`, `templates/steer_input.txt`, `store/supervisor.rs` (`drop_handoff_note`), `drivers/fake.rs` and `drivers/fake/tests.rs` (the steer steps), `tests/supervisor_steer.rs`, `tests/m1_scenario.rs` (its stub list line only), `docs/design-m3.md` (the 6.4 order text of #311).
- **Do not touch.** The wave 0 glue files.
- **Acceptance.** One machine test for each row of 7.6, of 13.2 and of 13.1. With FakeDriver: a steer into a running turn (both inputs `done`); a held steer (a second turn, `BeginTurn` with the steered text); a steer refused at the end of a turn (`pending`, no attempt); an `Urgent` during a step, in `needs_approval` (the steer follows the answer), in a paused room (no claim); Stop turn with a held steer (`InputsCancelled`, `pending`, the next turn takes it); an exit with a steered input (the exit rules); a Start fresh with no open session and a stop of the core before its first turn gives no handoff note at the next start (#311); a `TurnStarted` during a compaction step is a turn of the CLI (#307). The termination property runs with the new inputs. The reference parser reads the steer text.
- **Depends on.** 2.1; 1.2 and 1.3 for the driver facts.
- **Wave 3, size L, high risk. Live: no.**

### 3.2 Export and the data commands

- **Goal.** Design-m4 section 8 (export, delete command glue) and the Data commands of 9.
- **Read first.** design-m4 6.5, 8, 9 (Data row), 18 (decisions 5 and 7); PRD 11.8, 12; `docs/drivers.md` "Never log".
- **Contract.** `room_export` (one read transaction); `export/{mod,markdown,json}.rs`; `export_room` with the Rust save panel and `export_room_to`; `delete_room` command → `HubHandle::delete_room`; `get_data_info`; `reveal_data_dir` with the Rust side of the opener plugin.
- **Owns.** `export/**`, `store/read.rs` (`room_export` only), `commands/data.rs`, `tests/export.rs`.
- **Do not touch.** `store/hub.rs` (2.1), `hub/**`.
- **Acceptance.** Tests: each part of 8.1 in both formats; the JSON has no `tokenHash`, no session ID, no approval input, no transcript text (a test searches the output for each); the fence rule with a body that holds three and four backticks; the quoting of names; an empty room; a removed member; the atomic write (a failed write leaves no partial file); the file mode 0600. `export_room` with a cancelled panel returns `null` (a stand-in panel). No command takes a path.
- **Depends on.** 2.1.
- **Wave 3, size M. Live: no.**

### 3.3 Notifications

- **Goal.** Design-m4 section 10.
- **Read first.** design-m4 10, 18 (decision 6); PRD 7.5, 11.8; `events.rs`.
- **Contract.** `notify::Notifier` (an `EventSink` that passes each event on), `rules::decide` with its state, `desktop.rs` with the Rust side of the notification plugin and the focus check of the main window; the commands of the notify area.
- **Owns.** `notify/**`, `commands/notify.rs`, `tests/notify.rs`, `lib.rs` (the wrap of the event sink only; coordinate with 2.3 in the PR text).
- **Do not touch.** `events.rs`, `hub/**`, `supervisor/**`.
- **Acceptance.** Tests of `rules::decide` for each trigger and each toggle; no notice while focused (except the test notice); the merge in 10 s; the text of each notice holds no body, path or input (a test posts a body with a marker text and searches each notice). The desktop call is behind a trait, and the tests use a recording stand-in.
- **Depends on.** 0.1.
- **Wave 3, size M. Live: no (L3 looks at a real notice).**

---

## Wave 4

### 4.1 UI: the settings groups

- **Goal.** The five groups of design-m4 9 and 14.3.
- **Read first.** design-m4 6, 9, 10, 14.3, 18 (decisions 1, 3, 6); PRD 11.8; design-m3 12, 13.5.
- **Contract.** The props of 14.3. Providers: each field of the row, "Check again", Choose CLI and Use automatic, the API-key toggle with the warning "Turns of this provider then use your API key and its billing when the subscription login is not found.", the probe warning, the catalog note. Defaults: the role defaults with the model and effort rules of 9. Rooms: the guardrail fields with the ranges of the room settings dialog. Notifications: four toggles and the test button. Data: the paths, Show in Finder, Export with the receipt path.
- **Owns.** `src/features/settings/**`, `src/features/wizard/**` (the fill from the role and room defaults).
- **Do not touch.** `src/state/**`, `src/core/**`.
- **Acceptance.** Tests for each group: each field, save, the error text of each refused value, a provider in each status (not found, untested version, login needed, API key route, probe failed), the toggle sends the setting and shows the new statuses, the role default fills a new agent, a model that the list lacks falls back with the note, the export receipt. The provider name test passes.
- **Depends on.** 2.2, 3.2, 3.3.
- **Wave 4, size L. Live: no.**

### 4.2 UI: Urgent toggle, transcript row, catalog texts, room actions, #293 UI items

- **Goal.** The UI of design-m4 5.5, 7.1, 7.7, 8.3 and the UI items of 13.3.
- **Read first.** design-m4 5.5, 7.1, 7.7, 8.3, 13.3, 14.3; design-m3 13.4, 13.5.
- **Contract.** The Urgent toggle and its help (enabled only with a recipient, not `fyi`, a running room); the `steered` row of the drawer ("Urgent message", folded); the agent form texts from `ProviderStatus.texts` (empty `providerText.ts` of the three constants; remove its entry from the allow list of the provider name test); the `from_fallback` note of the model select; Export and Delete room in the room actions (Delete only for a closed room, the confirmation of 8.3 with the worktree paths); the bidi isolation of the working directory and of file paths in the tray; `settingsOf` keeps the prompt and the role as typed.
- **Owns.** `src/features/{composer,transcript,agentForm,roomSettings,approvals}/**`.
- **Do not touch.** `src/state/**`, `src/core/**`, `src/features/settings/**`.
- **Acceptance.** Tests: the toggle in each state; the post carries `urgent`; the drawer row; the preset help of each provider from a fake status; the adopt note on the Existing session tab; the fallback note; Delete hidden for a running room and the confirmation text; the tray path with a bidi character shows isolated; the prompt with leading spaces is kept. The provider name test passes with an empty allow list.
- **Depends on.** 3.1, 1.1.
- **Wave 4, size M. Live: no.**

### 4.3 Release build, workflow and README install

- **Goal.** Design-m4 section 11.
- **Read first.** design-m4 11, 18 (decision 2); `docs/reference/vibe-code/app.md` sections 7 and 8, "Warnings"; `docs/drivers.md` "Agent CLIs from a Finder-launched app (#33)"; `.github/workflows/ci.yml`.
- **Contract.** `pnpm release:mac`; `release.yml` (tag and manual; `check:ci`; build; optional signing by secrets, never an empty secret exported; the smoke test of 11.3; a draft release with the DMG and `SHA256SUMS`); the version check of the tag; the README "Install" section.
- **Owns.** `.github/workflows/release.yml`, `package.json` (scripts only), `src-tauri/tauri.conf.json` (the `bundle` section only), `README.md`, `scripts/release-smoke.mjs` (new).
- **Do not touch.** `ci.yml` (it stays as it is), product code.
- **Acceptance.** A manual run of the workflow on the PR branch (`workflow_dispatch`) builds the DMG with an ad-hoc signature, the smoke test finds the ready line in the temporary data directory and leaves no process, and the draft release has the two files (delete the draft after the check). `pnpm bundle` and CI do not change. With no Apple secrets, no signing step runs.
- **Depends on.** 2.3 (the ready line in the log file).
- **Wave 4, size M. Live: no. Owner: the Apple secrets only with decision 2 (a).**

---

## Wave 5

### 5.1 M4 scenario test and property test

- **Goal.** design-m4 15.1 with `FakeProvider`, the real core and the HTTP bus; the new operations of the property test.
- **Read first.** design-m4 15, 15.1; `tests/m3_scenario.rs`; `tests/hub_property.rs`.
- **Owns.** `tests/m4_scenario.rs`, `tests/hub_property.rs`, `tests/common/**`.
- **Do not touch.** Each product file. A product bug found here goes to the issue that owns the file.
- **Acceptance.** Each step of 15.1 passes and is deterministic (a short repeat run of 10 passes). The property test has the operations of the "Property test" row of section 15; each delivery ends `done` or `failed`; `seq` has no gap.
- **Depends on.** 3.1, 3.2, 3.3.
- **Wave 5, size M. Live: no.**

### 5.2 Live test of M4 and the Finder runs (closes #33)

- **Goal.** design-m4 15.2 with the real CLIs, and the owner runs L3 and L4 (and L6 with decision 2 (a)) of 15.3.
- **Read first.** design-m4 11.2, 15.2 to 15.4; `tests/live_m3.rs`, `tests/live_common/`; `docs/drivers.md` "Agent CLIs from a Finder-launched app (#33)", "The M3 live test (#285)".
- **Build.** `tests/live_m4.rs` (cap 8 turns). A scrub rule for the path of a throwaway folder in `system/init` and in `thread/list` (13.3). The owner instructions for L3 and L4 in `docs/drivers.md`: download the draft DMG, the double-click, what to look at, which log lines to copy (they hold no personal value), the Documents room.
- **Owns.** `tests/live_m4.rs`, `tests/live_common/**`, `docs/drivers.md` (a section "The M4 live test" and the L3, L4, L6 results), `tests/fixtures/**` (new recordings only), the PRD lines of section 17 item 12 (the #33 state).
- **Do not touch.** Product code.
- **Acceptance.** Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped". With it, each step of 15.2 passes within the cap; the output folder has `results.md` with the CLI versions and the turn count; fixtures of the Codex output kinds of 13.3 from a thread of the app. L3 and L4 results recorded from the owner's report. No process left; the CLI settings files unchanged; no bus token in a log or an argument.
- **Depends on.** All earlier waves, the release draft of 4.3, the owner's approval and the owner steps.
- **Wave 5, size M. Live: yes (about 6 turns, plus 3 turns in the owner steps).**

### 5.3 PRD 12 review before the release

- **Goal.** One review of the release candidate against PRD 12 and the "Rules the code must keep" of AGENTS.md, by a reviewer that did not write M4 code.
- **Read first.** PRD 12; AGENTS.md "Rules the code must keep"; design-m4 2, 5.1, 6.5, 8.1, 10.1, 12.
- **Check.** The CSP of the bundle and `capabilities/main.json` (no dialog, opener, notification or shell permission for the webview); no command that takes a path to write or run; markdown sanitizing (no raw HTML, no remote image, links with a confirmation); the log levels of bodies and tool inputs, also in the log file; the "Never log" outputs absent from the log file and the exports; the API-key route only with the opt-in; the catalog holds no flag and no route variable.
- **Owns.** A review comment on the release PR, and issues for each finding. No code.
- **Acceptance.** Each point has a result. Each P0 or P1 finding has an issue in M4.
- **Depends on.** All.
- **Wave 5, size S. Live: no.**
