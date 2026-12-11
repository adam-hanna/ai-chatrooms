# M3 issue drafts

These are the drafts of the M3 issues of `docs/design-m3.md`, section 18. The orchestrator opens them on GitHub after the owner accepts the design and answers its section 17. Each issue names the design sections that it builds. The rules of `AGENTS.md` and of the coder base apply to each one.

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. A change of a hook or of the dispatch of wave 0 waits for the orchestrator.
- A contract change goes into `docs/design-m3.md` in the same PR (section 15 of that file).
- Each test uses `FakeDriver` or a stand-in CLI. Never run the real `claude` or `codex` CLI unless the issue says "Live: yes" and the owner approved the run.
- The PR says `Closes #N` and cites the PRD and design sections.

---

## Wave 0

### 0.1 M3 contracts: types, migration, trait, commands, stubs, file moves, PRD

- **Goal.** Put each M3 contract into the code with stubs, so that the issues of waves 1 to 5 each fill their own files. No M3 behaviour.
- **Read first.** design-m3 sections 2 to 6, 11.1, 11.4, 13.1, 13.2, 13.5, 15, 16; design-m2 section 13 ("Adjustments of the contracts issue", the pattern to copy).
- **Contract.**
  - `model/`: the enums of 3.1, `context.rs`, `approvals.rs`, `AgentSettings` and `AgentDefaults` in `settings.rs`, the room events of 3.4, the view fields of 3.5, `MemberStatus.context` and `queued`, `Member` fields of 3.3, `ContextRevs.prompt`. ts-rs derives, `pnpm bindings`.
  - The migration of 4.1 (`pnpm migration:new m3_sessions`) and the row mapping of the new columns (old rows give the defaults of 3.3).
  - `drivers/mod.rs`: the changes of 5.1. The two real drivers return `Unsupported` for `describe_session` and give `key: String::new()`, `note: None` where they build the event (they build none yet). `DriverFactory::capabilities` returns the current M2 values for the real drivers. `FakeDriver` compiles with the new fields (no new behaviour).
  - `supervisor/`: `git mv machine.rs machine/mod.rs` and `actor.rs actor/mod.rs`; the hook files and stubs of 6.3; the inputs and effects of 6.4 with the redacted `Debug`; the commands of 6.1, routed by the manager to the actor; `sessions.rs` with the hook of the model list pattern (design-m2 6.6) that answers `NotImplemented`; at startup the manager calls `actor::approval::close_stale` (stub: does nothing).
  - `hub/`: the commands of 11.1 with the dispatch in `actor.rs` and stubs in the new `hub/members.rs` (`NotImplemented`); `SupervisorLink` methods of 6.1 (the supervisor handle forwards them); `TurnBatch.you` (always `None`); `HubError` values of 11.3.
  - `store/`: the signatures of 4.2 as stubs that return `StoreError::NotImplemented`, in `store/approvals.rs`, `store/settings.rs` and the existing files. `open_session` gets the `handoff_note` parameter (M1 callers pass `None`).
  - Commands of 13.1: `command_list.rs`, new areas `approvals.rs`, `context.rs`, `sessions.rs`, `settings.rs`, `transcript.rs`, and `stop_turn`, `start_fresh`, `edit_member` in `members.rs`. Each command is a thin call of the hub, the supervisor or the store. The event `approval://changed` in `events.rs` and `src/core/events.ts`. `src/core/commands.ts`.
  - UI stubs: `features/approvals/ApprovalsTray.tsx`, `features/transcript/TranscriptDrawer.tsx`, `features/settings/SettingsPage.tsx` ("not built yet"), the new props of `AgentForm` and `MembersPanel` (unused), reducer no-op cases for `approval://changed`.
  - `tests/architecture.rs`: `approvals` is a supervisor table; no provider name in the new files. `tests/m1_scenario.rs`: the stub list of each later issue in its own `const` (design-m2 13).
  - The PRD changes of section 16 that the owner accepted, the answers of section 17 in design-m3, and one line in `AGENTS.md` ("The engineering design for M3 is `docs/design-m3.md`") and the end of the interim rule in its rule list.
- **Owns.** `src-tauri/migrations/<ts>_m3_sessions.sql`, `src-tauri/src/{lib.rs,events.rs,command_list.rs,commands.rs}`, `model/**`, `store/{mod.rs,rows.rs,approvals.rs,settings.rs}` (stubs only in `hub.rs`, `read.rs`, `supervisor.rs`: signatures), `drivers/mod.rs`, the event build sites of `drivers/claude/` and `drivers/codex/` (fields only), `drivers/fake.rs` (fields only), `supervisor/**` (moves, enums, hooks, routing), `hub/{mod.rs,actor.rs,members.rs}`, `bus_mcp/tools.rs` (tool list entry only), `commands/**` (new areas; thin), `tests/architecture.rs`, `tests/m1_scenario.rs`, `src/core/**`, `src/state/reducer.ts` (no-op case), the three new feature stubs, `src/bindings/**`, the PRD, `AGENTS.md`, `docs/design-m3.md`.
- **Do not touch.** `docs/drivers.md`, `spikes/**`.
- **Acceptance.** `pnpm check` passes. Each M1 and M2 test passes with no change of its assertions. Each stub returns `NotImplemented` (or the M2 behaviour where 6.3 says so). The bindings test sees one file for each new type. The migration test applies the new migration to an M2 database and reads old rows with the defaults.
- **Depends on.** The owner's answers to design-m3 section 17.
- **Wave 0, size L. Live: no.**

### 0.2 Live checks C1 to C9

- **Goal.** Replace each "not tested" that the M3 contracts depend on with a tested answer (design-m3 14.3).
- **Read first.** design-m3 5.2, 5.3, 14.3, 17 (decision 4); `docs/drivers.md` "Permissions (#7)", "Permissions (#12)", "Context: compaction and context usage (#6)"; `spikes/README.md`.
- **Contract.** None. The answers decide decision 4 and confirm sections 5.2, 5.3. A result that differs from the design goes into the PR description as a proposed design change.
- **Owns.** `spikes/**` (new binaries or steps), `docs/drivers.md` (a new section "M3 live checks"), `spikes/fixtures/**`.
- **Do not touch.** `src-tauri/**`, `src/**`, the design files.
- **Acceptance.** Each of C1 to C9 has a result in `docs/drivers.md` with the CLI versions, the exact messages (scrubbed), the turn count, and "Not tested" for what stays open. Each run is in a throwaway git directory, on the subscription login, with no API key. The settings files of the CLIs have the same size and modification time after the run. No personal data in the commit.
- **Depends on.** The owner's approval of the run (about 10 turns).
- **Wave 0, size M. Live: yes.**

---

## Wave 1

### 1.1 M3 store and FakeDriver steps

- **Goal.** Each store method of design-m3 4.2 for real, and the scripted M3 steps of `FakeDriver`.
- **Read first.** design-m3 3, 4, 5.1, 14 (the FakeDriver row); design 3.3.
- **Contract.** Section 4.2. `FakeStep` gets: `PermissionRequest { id, tool, input, key, note }`, `PermissionClosed`, `Compacted { cause, before }`, `CompactResult(Result)`, `Usage { tokens, window }`, `SetModelResult`, `SetPresetResult` (with `RestartNeeded`), `Sessions(Vec<SessionSummary>)`, `Describe(Result)`. The fake records each `answer_permission`, `compact`, `interrupt`, `set_model`, `set_permission_preset` and each `LaunchConfig` of `start` and `resume`.
- **Owns.** `store/{approvals.rs,settings.rs,hub.rs,read.rs,supervisor.rs,rows.rs}`, `drivers/fake.rs`, `drivers/fake/tests.rs`.
- **Do not touch.** `store/mod.rs` (wave 0 owns the migration list), any `supervisor/` or `hub/` file.
- **Acceptance.** One test for each method, also each `Conflict` and `NotFound`. The query plan test for each index of 4.1. `edit_member` adds the revisions of 11.4 in one transaction. `reset_seen` never raises a value. `measure_compaction` writes only the last open event of the member. `transcript` pages with no gap. The fake tests cover each new step.
- **Depends on.** 0.1.
- **Wave 1, size M. Live: no.**

### 1.2 Claude driver for M3 (closes #263)

- **Goal.** Each Claude row of design-m3 5.2.
- **Read first.** design-m3 5.1, 5.2, 7.3; design 2.2 and the Claude rules of design 5.4; `docs/drivers.md` "Summary for the drivers", "Permissions (#7)", "Context (#6)", "Turn control (#5)", "List sessions", the result of 0.2 (C3 to C6); `docs/reference/vibe-code/`.
- **Contract.** Section 5.1 and 5.2. `capabilities()` and `DriverFactory::capabilities` give the PRD 6.1 values with `steer: false`, `interrupt: true`.
- **Owns.** `drivers/claude/**`, `tests/claude_driver.rs`, `tests/fixtures/claude-*/**`.
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (put each new fact and each "not tested" in the PR description; 5.1 records them).
- **Acceptance.** Parser and driver tests replay recorded fixtures (the spike recordings of #5, #6, #7 and of 0.2) for: a request, two open requests, allow, deny with a reason, a close at the `result` and at the exit, the oversize request (#263: deny by `request_id`, the warning), `/compact` success and the "does nothing" case, the window from `get_context_usage` once in each process, `set_model` with `get_settings`, `set_permission_mode`, `RestartNeeded` for Full auto, `interrupt`, the session scan and `describe_session` on a temporary config folder (no personal line logged). Each flag of the presets is in `required_flags` or `undeclared_flags`. No `updatedPermissions`, no `interrupt: true` in any answer (a test reads each answer).
- **Depends on.** 0.1, 0.2.
- **Wave 1, size L. Live: no.**

### 1.3 Codex driver for M3

- **Goal.** Each Codex row of design-m3 5.3.
- **Read first.** design-m3 5.1, 5.3, 7.3, 17 (decision 4); design 2.2; `docs/drivers.md` "Permissions (#12)", "Context (#11)", "Turn control (#10)", "`thread/list`", "Loaded threads (#205)", "Project trust (#194)", the result of 0.2 (C1, C2, C7 to C9).
- **Contract.** Section 5.1 and 5.3, with the answer of decision 4.
- **Owns.** `drivers/codex/**`, `tests/codex_driver.rs`, `tests/fixtures/codex-*/**`.
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (as 1.2).
- **Acceptance.** Fixture tests for: both request kinds (the file change input from the started item), allow, deny with the steered reason, a close at `serverRequest/resolved` and at `turn/completed`, two open requests on one thread, the `key` with no `reason`, the note of a command, `thread/compact/start` and the compaction turn (no `TurnStarted`), the usage rule inside a compaction, the preset and the model on the next `turn/start`, `turn/interrupt` after `turn/started` only, `thread/list` and `thread/read`, the preset settings of each `thread/start`, `thread/resume` and `turn/start`. A test reads each request that the driver sends: never `acceptWithExecpolicyAmendment`, `config/value/write` or `config/batchWrite`.
- **Depends on.** 0.1, 0.2.
- **Wave 1, size L. Live: no.**

---

## Wave 2

### 2.1 Hub and bus for M3

- **Goal.** The hub side of Edit, `request_compact`, the room events of the supervisor, the seen reset, adoption at add, and `needsApproval`.
- **Read first.** design-m3 3.3, 3.4, 8.5, 9.2, 10.1, 11; design-m2 5.7, 7.1.
- **Contract.** Sections 11.1 to 11.4, 9.2 (`validate_new_member`), `validate_agent_settings`.
- **Owns.** `hub/members.rs`, `hub/batch.rs`, `hub/validate.rs`, `bus_mcp/tools.rs`, `bus_mcp/server.rs` (tests only), `commands/lifecycle.rs` (the adopt checks of `add_member`), `commands/members.rs` (`edit_member`), `tests/hub_members.rs`.
- **Do not touch.** `hub/actor.rs` (the dispatch of 0.1), `store/**`, `supervisor/**`.
- **Acceptance.** One test through the real hub for: EditMember (each field, the revisions, `MemberEdited`, the link call, a removed member, a closed room), RequestCompact (each error of 11.3, the action of each policy, the link call, the moderator names itself), ResetSeen (min rule; the next batch carries the roster, brief and `[you]` parts), MemberEvent (only the four kinds), MeasureCompaction (the same `id` emitted again), add of an adopted member (`SessionInUse`, `terminalClosed`, no worktree, `MemberJoined { adopted }`), `needsApproval` in `RoomChanged` when a status enters or leaves `needs_approval`. `request_compact` over HTTP. The tool list of the moderator has it; the other agents do not.
- **Depends on.** 1.1.
- **Wave 2, size M. Live: no.**

### 2.2 Turn input and card texts for M3

- **Goal.** The texts of design-m3 11.5.
- **Read first.** design-m3 8.3, 8.5, 8.6, 9.3, 9.4, 11.5; design-m2 7.2 to 7.4; design 4.2 (the marker and the reference parser).
- **Contract.** `TurnExtras`, `FirstTurn`, `render_first_turn`, `render_turn_input_with`, `handoff_request_text`, `render_instructions` with the revisions.
- **Owns.** `supervisor/turn_input.rs`, `supervisor/card.rs`, `src-tauri/templates/**`, the card text in the PRD (8.3; the PRD test compares it).
- **Do not touch.** `supervisor/machine/**`, `supervisor/actor/**`.
- **Acceptance.** Exact-text tests for the `[you]` and `[keep]` blocks, each first turn, and the order of 11.5. The marker grows past each copied text (the note, the keep text, the prompt, the instructions). The reference parser reads each new form and refuses a `[you]` block inside a message. The card test still matches PRD 8.3.
- **Depends on.** 0.1.
- **Wave 2, size M. Live: no.**

### 2.3 Supervisor: approvals and Stop turn

- **Goal.** Design-m3 sections 7 and 10.2 in the supervisor.
- **Read first.** design-m3 6, 7, 10.2; design 4.2 (the machine, the termination property, the redaction rule).
- **Contract.** The rows of 7.3 and 10.2; `actor::approval::{open, answer, close, close_stale}`.
- **Owns.** `supervisor/machine/approval.rs`, `supervisor/machine/control.rs`, `supervisor/actor/approval.rs`, `commands/approvals.rs`, `tests/supervisor_approvals.rs`.
- **Do not touch.** `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs` (wave 0 glue), `drivers/fake.rs`.
- **Acceptance.** One machine test for each row of 7.3 and 10.2. With FakeDriver: a request blocks only its own member (a second member completes a turn during the wait); two open requests; a rule answers with no row and writes a transcript event; a revoke stops the rule; a close by the driver, by the end of the turn and by a stop; an answer after a close gives `NotAnswerable`; startup closes each open row and emits it; Stop turn sets the deliveries `done`; `approval://changed` for each change. The termination property runs with requests, answers and stops.
- **Depends on.** 1.1.
- **Wave 2, size M. Live: no.**

---

## Wave 3

### 3.1 Supervisor: context

- **Goal.** Design-m3 section 8 in the supervisor: the meter, the triggers, the compaction step, provider compaction, the seen reset, the measure, restart with handoff.
- **Read first.** design-m3 6, 8, 11.2, 11.5; PRD 8.4, 8.5.
- **Contract.** The steps of 8.2 to 8.6; `actor::context::*`; `commands/context.rs` (`compact_member`, `restart_member`).
- **Owns.** `supervisor/machine/context.rs`, `supervisor/actor/context.rs`, `commands/context.rs`, `tests/supervisor_context.rs`.
- **Do not touch.** The wave 0 glue files, `supervisor/turn_input.rs`, `supervisor/card.rs`.
- **Acceptance.** Machine tests for each trigger and each step, also: no compaction in a turn; a human request replaces a queued one; a failed compaction is not tried again before the next delivery turn; `Capabilities.compact` false gives a restart; a provider compaction in `running` changes no state. With FakeDriver: the meter in `member://changed`; `Compacted` and the measure in the room events; the reset of `seen` and the update blocks in the next turn input; the keep note for a driver with `compact_keep: false`; handoff with the note in the new session row and the first turn; a failed handoff keeps the session; deliveries stay `pending` during each step; an exit during a step.
- **Depends on.** 2.1, 2.2.
- **Wave 3, size L. Live: no.**

### 3.2 Supervisor: adoption, session list, Edit, Start fresh

- **Goal.** Design-m3 sections 9 and 10.1 in the supervisor.
- **Read first.** design-m3 6, 9, 10.1; design-m2 6.6 (the model list pattern).
- **Contract.** The rows of 9.3; `due_apply_step` and `Reload`; `sessions.rs`; `actor::session::*`; `commands/sessions.rs`; `start_fresh` (thin, exists).
- **Owns.** `supervisor/machine/session.rs`, `supervisor/actor/session.rs`, `supervisor/sessions.rs`, `commands/sessions.rs`, `tests/supervisor_sessions.rs`.
- **Do not touch.** The wave 0 glue files, `supervisor/turn_input.rs`.
- **Acceptance.** Machine tests for each row of 9.3 and 10.1. With FakeDriver: the list leaves out the sessions that the app knows and cuts the first prompt; `describe_session`; an adopt resumes with no `start`, opens the row with `adopted` at once, and sends the adopt first turn; `UnknownSession` at an adopt gives `SessionNotFound` and no new session; Edit applies the model, effort and preset before the next prompt; `RestartNeeded` resumes the same session with the new preset; Start fresh ends the session and sends the start-fresh first turn.
- **Depends on.** 2.1, 2.2.
- **Wave 3, size M. Live: no.**

### 3.3 UI: state and the approvals tray

- **Goal.** The UI state of design-m3 13.3 and the approvals tray of 13.4.
- **Read first.** design-m3 7, 13; design 8.3; design-m2 11.3.
- **Contract.** `UiState` additions, the controller calls of each new command, the event handling of 13.2, `ApprovalsTray` props, the mount of the tray, the drawer and the settings page in `App.tsx` and `RoomView.tsx`.
- **Owns.** `src/state/**`, `src/App.tsx`, `src/features/room/**`, `src/features/approvals/**`.
- **Do not touch.** `src/core/**` (wave 0), the other feature folders.
- **Acceptance.** Reducer tests: approvals add, replace, remove, resync; a room event with a known `id` replaces it; the transcript pages; the settings view. Tray tests: each field, the note as a warning, the three answers, the keys `A`, `D`, `Enter`, the arrow keys, a request that closes during a deny leaves the tray with the error text. The bundle builds (`pnpm bundle`) when a new dependency is added.
- **Depends on.** 0.1 (the fake core). A dev run needs 2.3.
- **Wave 3, size M. Live: no.**

---

## Wave 4

### 4.1 UI: members panel, transcript drawer, timeline and sidebar

- **Goal.** The parts of design-m3 13.4: members panel, drawer, timeline events, sidebar badge.
- **Read first.** design-m3 8.1, 10, 13.4, 13.5; PRD 11.4, 11.5.
- **Owns.** `src/features/members/**`, `src/features/transcript/**`, `src/features/timeline/**`, `src/features/sidebar/**`.
- **Do not touch.** `src/state/**`, `src/features/agentForm/**`.
- **Acceptance.** The meter in each state (percent, tokens only, not reported, stale, queued, compacting). Compact dialog with the keep note for `compactKeep: false`. Each action shows only with its capability and its states. Stop turn in `running` and `needs_approval`. Start fresh with its confirmation. The drawer: folded input, tool calls, permission rows, bus tools styled apart, Load older, Message this agent. The timeline texts of each new room event, also the change of `after_tokens`. The sidebar badge counts `needsApproval`.
- **Depends on.** 3.3.
- **Wave 4, size M. Live: no.**

### 4.2 UI: agent form, Existing session, settings page (closes #52)

- **Goal.** The agent form of design-m3 13.4 in its three modes, the Existing session tab, and the settings page of section 12.
- **Read first.** design-m3 9, 10.1, 12, 13.4, 13.5; PRD 11.6, 11.8; design-m2 10.
- **Owns.** `src/features/agentForm/**`, `src/features/wizard/**`, `src/features/settings/**`.
- **Do not touch.** `src/state/**`, `src/features/members/**`.
- **Acceptance.** The preset select with the provider text and the Full auto badge; the context policy and threshold with the range; new agents take the defaults (the moderator policy for the moderator); edit mode keeps the name and the provider read-only and lists the rules with Remove; Existing session lists sessions, accepts a pasted ID, shows another working directory, requires the confirmation, locks the worktree off; the settings page saves, shows the Full auto warning, and refuses a threshold out of range.
- **Depends on.** 3.3.
- **Wave 4, size L. Live: no.**

### 4.3 M3 scenario test

- **Goal.** design-m3 14.1 with `FakeProvider`, the real core and the HTTP bus.
- **Read first.** design-m3 14.1; `tests/m2_scenario.rs`.
- **Owns.** `tests/m3_scenario.rs`, `tests/common/**`.
- **Do not touch.** Each product file. A product bug found here goes to the issue that owns the file.
- **Acceptance.** Each step of 14.1 passes and is deterministic (a short repeat run of 10 passes).
- **Depends on.** 2.3, 3.1, 3.2.
- **Wave 4, size M. Live: no.**

---

## Wave 5

### 5.1 Live test of M3

- **Goal.** The "done when" of PRD 13, M3, with the real CLIs (design-m3 14.2), and the record of each new driver fact.
- **Read first.** design-m3 14.2; `tests/live_m2.rs`, `tests/live_common/`; the PR descriptions of 1.2 and 1.3 (their "not tested" lists).
- **Owns.** `tests/live_m3.rs`, `tests/live_common/**`, `docs/drivers.md` (a section "The M3 live test", and the facts of 1.2 and 1.3), `tests/fixtures/**` (new recordings only).
- **Do not touch.** Product code.
- **Acceptance.** Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped". With it, and with `AICHATROOMS_LIVE_ADOPT_DIR` from the owner step, each step of 14.2 passes within the room budget of 30 turns. The scrubbed output folder has `results.md` with the CLI versions and the turn count. No process is left; the CLI settings files did not change; no bus token in a log or an argument.
- **Depends on.** All earlier waves, the owner step and the owner's approval of the run (about 22 turns).
- **Wave 5, size M. Live: yes.**

### 5.2 Property test for M3

- **Goal.** The new operations of design-m3 14 in `tests/hub_property.rs`.
- **Owns.** `tests/hub_property.rs`.
- **Acceptance.** New operations: a stop of a turn (its deliveries `done`), a crash while an approval is open, a compaction step with a crash, an Edit. The M2 checks stay; each delivery ends `done` or `failed`; `seq` has no gap.
- **Depends on.** 2.3, 3.1.
- **Wave 5, size S. Live: no.**
