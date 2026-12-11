# M3 issue drafts

These are the drafts of the M3 issues of `docs/design-m3.md`, section 18. The orchestrator opens them on GitHub. Each issue names the design sections that it builds. The rules of `AGENTS.md` and of the coder base apply to each one.

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. A change of a hook or of the dispatch of wave 0 (`supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs`, `hub/actor.rs`) waits for the orchestrator.
- A contract change goes into `docs/design-m3.md` in the same PR (section 15 of that file).
- Each test uses `FakeDriver` or a stand-in CLI. Never run the real `claude` or `codex` CLI unless the issue says "Live: yes" and the owner approved the run.
- The PR says `Closes #N` and cites the PRD and design sections.

---

## Wave 0

### 0.1 M3 contracts: types, migration, trait, commands, stubs, file moves, start facts

- **Goal.** Put each M3 contract into the code with stubs, and build the parts of the M1 start path that M3 changes, so that the issues of waves 1 to 5 each fill only their own files. No other M3 behaviour.
- **Read first.** design-m3 sections 2 to 6, 9.3, 11.1, 11.4, 13.1, 13.2, 13.5, 15; design-m2 section 13 ("Adjustments of the contracts issue", the pattern to copy).
- **Contract.**
  - `model/`: the enums of 3.1 (with `FirstTurnKind`), `context.rs`, `approvals.rs`, `AgentSettings` and `AgentDefaults` in `settings.rs`, the room events of 3.4 (with `FullAutoNotice`), the view fields of 3.5, `MemberStatus.context` and `queued`, the `Member` fields of 3.3, `ContextRevs.prompt`. ts-rs derives, `pnpm bindings`. `RoomSummary::from_room` counts `needsApproval`.
  - The migration of 4.1 (`pnpm migration:new m3_sessions`): the columns, `one_adopter`, `sessions.ready_at` with its data step, the approvals table, the indexes, the `FullAutoNotice` data step. The row mapping of the new columns, with the rounding and clamping of `compact_threshold`.
  - `drivers/mod.rs`: the changes of 5.1 (`describe_session`, `set_model(Option, Option)`, `Decision::DenyAndStop`, `key`, `note`, `RestartNeeded`, `Capabilities.interrupt`, `DriverFactory::capabilities`, `CompactionCause` from `model`). The two real drivers return `Unsupported` for the new methods and keep their M2 behaviour. `FakeDriver` compiles with the new fields.
  - `cli_env/`: `ProviderStatus.capabilities` from `DriverFactory::capabilities`.
  - `supervisor/`: `git mv machine.rs machine/mod.rs` and `actor.rs actor/mod.rs`; the hook files and stubs of 6.3; the inputs and effects of 6.4 with the redacted `Debug`; the commands of 6.1, routed by the manager to the actor; `sessions.rs` with the hook of the model list pattern (design-m2 6.6) that answers `NotImplemented`; at startup the manager calls `actor::approval::close_stale` (stub: does nothing).
  - **The start path of 6.5, for real**: `Machine::new` with `StartFacts`, the choice at `Begin`, `PromptFirstTurn(id, kind)` with the dispatch to the hooks of each kind (the stubs give `NotImplemented`; `Plain` keeps the M2 text), `OpenSession` with the origin, `MarkReady` at the completion of a first turn, the adoption rows of 9.3 (the `Resume` of the adopt ID, `OpenSession { Adopted }`, `SessionNotFound`), the effect sequences of the table in 6.4. Machine tests for each row of 6.5 and 9.3. The termination property runs with the new inputs.
  - `hub/`: the commands of 11.1 with the dispatch in `actor.rs` and stubs in the new `hub/members.rs` (`NotImplemented`); `SupervisorLink` methods of 6.1 (the supervisor handle forwards them); `TurnBatch.you` (always `None`); `input_revs` holds `PartialRevs` (8.5; `finish_revs` keeps the M2 behaviour until 2.1); `HubError` values of 11.3; `set_member_status` emits `RoomChanged` when the count of `needs_approval` in the room changes (as it does for the quiet flag).
  - `store/`: `start_facts`, `end_session_with_note` and `mark_session_ready` for real (the start path calls them). Each other signature of 4.2 as a stub that returns `StoreError::NotImplemented`, in `store/approvals.rs`, `store/settings.rs` and the existing files.
  - Commands of 13.1: `command_list.rs`, new areas `approvals.rs`, `context.rs`, `sessions.rs`, `settings.rs`, `transcript.rs`, and `stop_turn`, `start_fresh`, `edit_member` in `members.rs`. Each command is a thin call of the hub, the supervisor or the store. The event `approval://changed` in `events.rs` and `src/core/events.ts`. `src/core/commands.ts`.
  - UI stubs: `features/approvals/ApprovalsTray.tsx`, `features/transcript/TranscriptDrawer.tsx`, `features/settings/SettingsPage.tsx` ("not built yet"), the new props of `AgentForm` and `MembersPanel` (unused), reducer no-op cases for `approval://changed`.
  - `tests/architecture.rs`: `approvals` is a supervisor table; no provider name in the new files. `tests/m1_scenario.rs`: the stub list of each later issue in its own `const` (design-m2 13).
- **Owns.** `src-tauri/migrations/<ts>_m3_sessions.sql`, `src-tauri/src/{lib.rs,events.rs,command_list.rs,commands.rs}`, `model/**`, `cli_env/**` (the capabilities only), `store/{mod.rs,rows.rs,approvals.rs,settings.rs}` and the signatures in `store/{hub.rs,read.rs,supervisor.rs}`, `drivers/mod.rs`, the event build sites and the new trait methods of `drivers/claude/` and `drivers/codex/` (fields and `Unsupported` only), `drivers/fake.rs` (fields only), `supervisor/**`, `hub/{mod.rs,actor.rs,members.rs}`, `bus_mcp/tools.rs` (tool list entry only), `commands/**` (thin), `tests/architecture.rs`, `tests/m1_scenario.rs`, `tests/supervisor.rs` (the moved machine tests), `src/core/**`, `src/state/reducer.ts` (no-op case), the three new feature stubs and the prop additions of `agentForm` and `members`, `src/bindings/**`, `docs/design-m3.md`.
- **Do not touch.** `docs/drivers.md`, `spikes/**`, the PRD, `AGENTS.md` (issue 0.3).
- **Acceptance.** `pnpm check` passes. Each M1 and M2 test passes with no change of its assertions. Each stub returns `NotImplemented` (or the M2 behaviour where 6.3 says so). The bindings test sees one file for each new type. The migration test applies the new migration to an M2 database: old rows read with the defaults, each old session is ready, a room with a Full auto agent has one `FullAutoNotice`, a second member with the same `adopt_session` is refused. A machine test for each row of 6.5 and 9.3.
- **Depends on.** The owner's answers to design-m3 section 17.
- **Wave 0, size L. Live: no.**

### 0.2 Live checks C1 to C9

- **Goal.** Replace each "not tested" that the M3 contracts depend on with a tested answer (design-m3 14.3).
- **Read first.** design-m3 5.2, 5.3, 10.2, 14.3, 17 (decisions 4 and 13); `docs/drivers.md` "Permissions (#7)", "Permissions (#12)", "Context: compaction and context usage (#6)"; `spikes/README.md`.
- **Contract.** None. The answers confirm sections 5.2, 5.3 and 10.2. A result that differs from the design goes into the PR description as a proposed design change.
- **Owns.** `spikes/**` (new binaries or steps), `docs/drivers.md` (a new section "M3 live checks"), `spikes/fixtures/**`.
- **Do not touch.** `src-tauri/**`, `src/**`, the design files.
- **Acceptance.** Each of C1 to C9 has a result in `docs/drivers.md` with the CLI versions, the exact messages (scrubbed), the turn count, and "Not tested" for what stays open. In particular: C1 records whether a `touch` on `on-request` + `read-only` gives a request, and whether `untrusted` and `granular` are accepted; C2 records the refusal of `git commit`, the escalation request, and that `config`, `hooks/` and the worktree gitdir stay read-only from the sandbox; C4 records whether a `control_cancel_request` comes for a waiting `can_use_tool` at an interrupt, and the deny with `interrupt: true` on the long-lived process; C7 records `cancel`. Each run is in a throwaway git directory, on the subscription login, with no API key. The settings files of the CLIs have the same size and modification time after the run. No personal data in the commit.
- **Depends on.** The owner's approval of the run (about 11 turns).
- **Wave 0, size M. Live: yes.**

### 0.3 PRD and `AGENTS.md` changes for M3

- **Goal.** The PRD changes of design-m3 section 16 and the `AGENTS.md` lines for M3, in a small documentation PR.
- **Read first.** design-m3 sections 16 and 17.
- **Owns.** The PRD, `AGENTS.md`.
- **Contract.** Each row of section 16 with the answer of section 17. `AGENTS.md`: "The engineering design for M3 is `docs/design-m3.md`"; the interim rule "each agent runs on Full auto" ends with M3; decision 10 in the rules about the settings of the user. The card text of PRD 8.3 does not change here (issue 2.2 changes it with the template).
- **Acceptance.** The PRD test (the card text) passes. Each changed PRD section names its design section.
- **Depends on.** The owner's answers to section 17.
- **Wave 0, size S. Live: no.**

---

## Wave 1

### 1.1 M3 store and FakeDriver steps

- **Goal.** Each store method of design-m3 4.2 that wave 0 left as a stub, and the scripted M3 steps of `FakeDriver`.
- **Read first.** design-m3 3, 4, 5.1, 6.5, 14 (the FakeDriver row); design 3.3.
- **Contract.** Section 4.2. `FakeStep` gets: `PermissionRequest { id, tool, input, key, note }`, `PermissionClosed`, `Compacted { cause, before }`, `CompactResult(Result)`, `Usage { tokens, window }`, `SetModelResult`, `SetPresetResult` (with `RestartNeeded`), `Sessions(Vec<SessionSummary>)`, `Describe(Result)`. The fake records each `answer_permission` (also `DenyAndStop`), `compact`, `interrupt`, `set_model`, `set_permission_preset` and each `LaunchConfig` of `start` and `resume`.
- **Owns.** `store/{approvals.rs,settings.rs,hub.rs,read.rs,supervisor.rs,rows.rs}`, `drivers/fake.rs`, `drivers/fake/tests.rs`, `tests/m1_scenario.rs` (only the line of its own stub list, `STUBS_273`: make it `&[]`).
- **Do not touch.** `store/mod.rs` (the migration list), any `supervisor/` or `hub/` file.
- **Acceptance.** One test for each method, also each `Conflict` and `NotFound`. The query plan test for each index of 4.1. `session_owner` finds an ID in `sessions` and in the `adopt_session` of an active member, and not of a removed one. `vendor_sessions` holds both kinds. `edit_member` adds the revisions of 11.4 in one transaction. `reset_seen` never raises a value. `measure_compaction` writes only the last open event of the member. `transcript` pages with no gap. The fake tests cover each new step.
- **Depends on.** 0.1.
- **Wave 1, size M. Live: no.**

### 1.2 Claude driver for M3 (closes #263)

- **Goal.** Each Claude row of design-m3 5.2.
- **Read first.** design-m3 5.1, 5.2, 7.3, 10.2, 17 (decisions 7, 10, 13); design 2.2 and the Claude rules of design 5.4; `docs/drivers.md` "Summary for the drivers", "Permissions (#7)", "Context (#6)", "Turn control (#5)", "List sessions", "M3 live checks (#271)" (C3 to C6); `docs/reference/vibe-code/`.
- **Contract.** Section 5.1 and 5.2. `capabilities()` and `DriverFactory::capabilities` give the PRD 6.1 values with `steer: false`, `interrupt: true`. `set_model(None, ..)` returns `RestartNeeded`.
- **Owns.** `drivers/claude/**`, `tests/claude_driver.rs`, `tests/fixtures/claude-*/**`.
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (put each new fact and each "not tested" in the PR description; 5.1 records them, also the new "Never log" lines below).
- **Notes from wave 0 (PR #289 and the live checks of #271).**
  - Add `2.1.341` to `TESTED_VERSIONS` in `drivers/claude/parser.rs`, next to `2.1.335`. The fixture test then needs each fixture kind for 2.1.341 in `tests/fixtures/claude-2.1.341/`: record or copy what is missing, and keep the `permissions/` recordings of #271.
  - `interrupt` and `answer_permission` return after the write to the CLI (design-m3 5.1). A repeat is harmless: a second `interrupt` with no running turn returns `Ok` and sends nothing; a second answer to a closed or answered `request_id` returns `Ok` and writes nothing. A `Timeout` of the actor does not mean "not sent".
  - The meter (design-m3 5.2, "Context"): tokens from the last `assistant` event of each turn; the window from `maxTokens` of `get_context_usage` (not `modelUsage.contextWindow`). claude 2.1.341 ignores `detail: "summary"`, so each request makes the full counting calls: send it at most one time after a turn (after the first `result` of each process and after the first `result` after `set_model`), never in a loop. Before the first value the window is `None`. Never log the setup lists of the reply (`memoryFiles`, `mcpTools`, `skills`, `slashCommands`, `agents`, `categories`, `messageBreakdown`, `gridRows`) above debug level; propose them for "Never log" in the PR description.
  - C4: an interrupt, or a deny with `interrupt: true`, gives `result` with `error_during_execution` / `aborted_streaming`: that is `Interrupted` (stopped), not `Failed`. An interrupt while a request waits gives a `control_cancel_request` for that request first: close it with no answer. Each turn of a long-lived process starts with a new `system/init`: it is not a new session. An exit code 1 after a stop that the app asked is not a crash.
  - C3: ignore the line `{"type":"system","subtype":"vcs_state_changed",…}`.
- **Acceptance.** Parser and driver tests replay recorded fixtures (the spike recordings of #5, #6, #7 and of 0.2) for: `vcs_state_changed` gives no event, a second `system/init` in one process is not a new session, the `aborted_streaming` result of a deny and stop and of an interrupt while a request waits is `Interrupted`, `get_context_usage` at most one time after a turn, a request, two open requests, allow, deny with a reason (no `interrupt` member), deny and stop (`interrupt: true`, the turn ends `Interrupted`), a close at the `result`, at the exit and at a `control_cancel_request`, the match key with no `description` (and no `timeout` for `Bash`), the oversize request (#263: deny by `request_id`, the warning), `/compact` success and the "does nothing" case, the synthetic summary of a `/compact` with keep text gives no `TextDelta` and no transcript row, the window from `get_context_usage` once in each process, `set_model` with `get_settings`, `set_permission_mode`, `RestartNeeded` for Full auto, `interrupt`, the session scan and `describe_session` on a temporary config folder (no personal line logged), no silence warning while a request waits. Each flag of the presets is in `required_flags` or `undeclared_flags`. No `updatedPermissions` in any answer, and `interrupt: true` only in `DenyAndStop` (a test reads each answer).
- **Depends on.** 0.1, 0.2.
- **Wave 1, size L. Live: no.**

### 1.3 Codex driver for M3

- **Goal.** Each Codex row of design-m3 5.3.
- **Read first.** design-m3 5.1, 5.3, 7.3, 10.2, 17 (decisions 4, 11, 13); design 2.2; `docs/drivers.md` "Permissions (#12)", "Context (#11)", "Turn control (#10)", "`thread/list`", "Loaded threads (#205)", "Project trust (#194)", "M3 live checks (#271)" (C1, C2, C7 to C9).
- **Contract.** Section 5.1 and 5.3 with decisions 4 and 11: Ask = `on-request` + `read-only`; Edit in worktree = `on-request` + `workspace-write` with `writableRoots: []`; `trusted` for each member.
- **Owns.** `drivers/codex/**`, `tests/codex_driver.rs`, `tests/fixtures/codex-*/**`, `tests/live_m3_checks.rs` (only a group filter for the live step below).
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (as 1.2).
- **Notes from wave 0 (PR #289 and the live checks of #271).**
  - `interrupt` and `answer_permission` return after the write (design-m3 5.1). A repeat is harmless: a second `turn/interrupt` with no running turn is not sent; a second answer to a closed or answered `id` writes nothing.
  - `availableDecisions` of a command request lists `accept`, `acceptWithExecpolicyAmendment` and `cancel`; `decline` is not in the list and still works. Do not filter the answer by the list. Never send `acceptWithExecpolicyAmendment`.
  - C7 fallback (design-m3 5.3, "Interrupt"): when an open request of the turn gets no `serverRequest/resolved` within 5 s after `turn/interrupt`, answer each open request with `cancel`. `cancel` is the deny and stop: the turn ends `interrupted`.
  - The error `responseTooManyFailedAttempts` with `httpStatusCode: 429` and `willRetry: false` keeps the M2 rule of `error_kind` (`RateLimited`). Do not add a second rule, and no text may say that the subscription limit is reached.
  - Codex writes one stderr `ERROR` line for each declined or cancelled action. It is not a failure.
  - `thread/read` with `includeTurns: false` for `describe_session`. The threads of the app-server have `source: "vscode"`.
  - Live step (the orchestrator runs it, 2 real turns). `live_m3_checks` runs each group today (11 turns). Add the variable `AICHATROOMS_LIVE_M3_GROUPS` (a comma list of group names; not set = each group; an unknown name fails before any process starts; the turn cap becomes the sum of the plans of the chosen groups). Then the orchestrator runs `AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_M3_GROUPS=c7 AICHATROOMS_LIVE_MODEL_CLAUDE=<model> AICHATROOMS_LIVE_MODEL_CODEX=<model> pnpm --dir <worktree> test:rust --test live_m3_checks -- --nocapture --test-threads=1` to answer the two open parts of C7: two requests at once on one thread, and `turn/interrupt` while a request waits (`serverRequest/resolved`?). Put the result in the PR description. When `turn/interrupt` closes the requests, the fallback stays as a guard.
- **Acceptance.** Fixture tests for: both request kinds (the file change input from the started item), a request with `availableDecisions` that has no `decline` (the deny still sends `decline`), the C7 fallback (no `serverRequest/resolved` within the time after `turn/interrupt` gives `cancel` for each open request), the 429 error of C7 gives `RateLimited`, allow, deny with the steered reason, deny and stop (`cancel`), an interrupt drops a reason steer that is not sent yet, a close at `serverRequest/resolved` and at `turn/completed`, two open requests on one thread, the `key` with no `reason`, the note of a command, no silence warning while a request waits, `thread/compact/start` and the compaction turn (no `TurnStarted`), the usage rule inside a compaction, the preset and the model on the next `turn/start`, `set_model(None, ..)` sends the `isDefault` model, `turn/interrupt` after `turn/started` only, `thread/list` and `thread/read`, the preset and trust settings of each `thread/start`, `thread/resume` and `turn/start`. A test reads each request that the driver sends: never `acceptWithExecpolicyAmendment`, `config/value/write` or `config/batchWrite`, and never a `writableRoots` entry.
- **Depends on.** 0.1, 0.2.
- **Wave 1, size L. Live: the C7 re-check above (the orchestrator runs it).**

---

## Wave 2

### 2.1 Hub and bus for M3

- **Goal.** The hub side of Edit, `request_compact`, the room events of the supervisor, the seen reset, the partial revisions, and adoption at add.
- **Read first.** design-m3 3.3, 3.4, 8.5, 9.2, 10.1, 11; design-m2 5.7, 7.1.
- **Contract.** Sections 11.1 to 11.4, 8.5 (`PartialRevs`), 9.2 (`validate_new_member` and the command checks), `validate_agent_settings`.
- **Owns.** `hub/members.rs`, `hub/batch.rs`, `hub/validate.rs`, `bus_mcp/tools.rs`, `bus_mcp/server.rs` (tests only), `commands/lifecycle.rs` (the adopt checks of `add_member`: `describe_session` through the supervisor handle, the `cwd` from the CLI), `commands/members.rs` (`edit_member`), `hub/lifecycle.rs` (only the map of the `Conflict` of `one_adopter` in `add_member` to `SessionInUse`; the check of `validate.rs` runs first in the same hub task, so the `Conflict` is a last guard), `tests/hub_members.rs`, `tests/m1_scenario.rs` (only the line of its own stub list, `STUBS_276`: make it `&[]`).
- **Do not touch.** `hub/actor.rs` (the dispatch of 0.1), `store/**`, `supervisor/**`.
- **Acceptance.** One test through the real hub for: EditMember (each field, the revisions, `MemberEdited`, the link call, a removed member, a closed room); RequestCompact (each error of 11.3, the action of each policy, the link call, the moderator names itself); ResetSeen (min rule; the next batch carries the roster, brief and `[you]` parts); a compaction inside a turn that carried only the roster keeps the reset of the brief after `FinishInputs` (8.5); `seen_at_start` sets `seen.prompt`; MemberEvent (only the four kinds); MeasureCompaction (the same `id` emitted again); add of an adopted member (`SessionInUse` from a session row and from the `adopt_session` of an active member with no session row, `terminalClosed`, no worktree, `MemberJoined { adopted }`); the command refuses an `adopt.cwd` that differs from the one of `describe_session` (a test with a stub supervisor). `request_compact` over HTTP. The tool list of the moderator has it; the other agents do not.
- **Depends on.** 1.1.
- **Wave 2, size M. Live: no.**

### 2.2 Turn input and card texts for M3

- **Goal.** The texts of design-m3 11.5.
- **Read first.** design-m3 6.5, 8.3, 8.5, 8.6, 9.3, 9.4, 11.5; design-m2 7.2 to 7.4; design 4.2 (the marker and the reference parser).
- **Contract.** `TurnExtras`, `FirstTurn`, `render_first_turn`, `render_turn_input_with`, `handoff_request_text`, `render_instructions` with the revisions.
- **Owns.** `supervisor/turn_input.rs`, `supervisor/card.rs`, `src-tauri/templates/**`, the card text in the PRD (8.3; the PRD test compares it).
- **Do not touch.** `supervisor/machine/**`, `supervisor/actor/**`.
- **Acceptance.** Exact-text tests for the `[you]` and `[keep]` blocks, each first turn, and the order of 11.5. The marker grows past each copied text (the note, the keep text, the prompt, the instructions). The reference parser reads each new form and refuses a `[you]` block inside a message. The card test still matches PRD 8.3.
- **Depends on.** 0.1, 0.3.
- **Wave 2, size M. Live: no.**

### 2.3 Supervisor: approvals and Stop turn

- **Goal.** Design-m3 sections 7 and 10.2 in the supervisor.
- **Read first.** design-m3 6, 7, 10.2, 17 (decision 13); design 4.2 (the machine, the termination property, the redaction rule).
- **Contract.** The rows of 7.3 and 10.2; the order of `AnswerPermission` (the record first, then the driver); `actor::approval::{open, answer, close, close_stale, transcript}`; `Machine::on_interrupt_failed`.
- **Notes from wave 0 (PR #289).**
  - The hook `actor::approval::transcript(actor, turn, log)` writes the `permission` row of 7.5: it calls `actor.flush_text(..)` first, then takes the index from `turn_log(turn).next_idx` and calls `append_turn_event`. A failure gives `effect_failed(Effect::PermissionLog { .. })`, which reaches `on_approval_effect_failed`.
  - A failed `Interrupt` (`TurnRunning` while the `prompt` call holds the driver, `Timeout`, `NoSession`, `Exited`) reaches `on_interrupt_failed`, with no backoff. The member stays "stop asked". A `StopTurn` in "stop asked" sends `Interrupt` again (design-m3 10.2); a repeat is harmless.
  - The tray can hold several open requests of one member (C4).
- **Owns.** `supervisor/machine/approval.rs`, `supervisor/machine/control.rs`, `supervisor/actor/approval.rs`, `commands/approvals.rs`, `tests/supervisor_approvals.rs`, `tests/m1_scenario.rs` (only the line of its own stub list, `STUBS_278`: make it `&[]`).
- **Do not touch.** `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs` (wave 0 glue), `drivers/fake.rs`.
- **Acceptance.** One machine test for each row of 7.3 and 10.2. With FakeDriver: a request blocks only its own member (a second member completes a turn during the wait); a request in a first turn goes back to `starting` after the answer; a request in the handoff turn is denied with no tray row; two open requests; a rule answers with no row and writes a transcript event; a revoke stops the rule; a close by the driver, by the end of the turn and by a stop; an answer after a close gives `NotAnswerable` and no driver answer; startup closes each open row and emits it; Stop turn in `running` sends `interrupt` and sets the deliveries `done`; Stop turn in `needs_approval` sends `DenyAndStop` for each open request before the `interrupt`; a second Stop turn in "stop asked" sends `interrupt` again; a failed `interrupt` keeps "stop asked"; `approval://changed` for each change. The termination property runs with requests, answers and stops.
- **Depends on.** 1.1.
- **Wave 2, size M. Live: no.**

---

## Wave 3

### 3.1 Supervisor: context

- **Goal.** Design-m3 section 8 in the supervisor: the meter, the triggers, the compaction step, provider compaction, the seen reset, the measure, restart with handoff.
- **Read first.** design-m3 6, 8, 11.2, 11.5, 17 (decision 12); PRD 8.4, 8.5.
- **Contract.** The steps of 8.2 to 8.6; `actor::context::*` (also `handoff_first_turn`; `actor/mod.rs` does `EndSessionWithNote` and `RoomEvent`); `commands/context.rs` (`compact_member`, `restart_member`).
- **Notes from wave 0 (PR #289).** Send `RoomEvent(Restarted { Handoff, trigger })` and clear the step in `on_handoff_done` (the success of the write; `mod.rs` starts the new session after it, or keeps the kind `Handoff` in `error`), never before the write. `restart_with_handoff` with no open session calls `on_handoff_end_failed` in the same call stack: change no state after the call. The Claude window comes after the first turn of each process (`None` before it): the threshold of 8.2 waits for a window.
- **Owns.** `supervisor/machine/context.rs`, `supervisor/actor/context.rs`, `commands/context.rs`, `tests/supervisor_context.rs`, `tests/m1_scenario.rs` (only the line of its own stub list, `STUBS_279`: make it `&[]`).
- **Do not touch.** The wave 0 glue files, `supervisor/turn_input.rs`, `supervisor/card.rs`.
- **Acceptance.** Machine tests for each trigger and each step, also: no compaction in a turn; a human request replaces a queued one; a human request runs in `held` (paused, busy, turn limit) and not in a `RateLimited` hold; a threshold request waits for `idle`; a failed compaction is not tried again before the next delivery turn; `Capabilities.compact` false gives a restart; a provider compaction in `running` changes no state. With FakeDriver: the meter in `member://changed`; `Compacted` and the measure in the room events; the reset of `seen` and the update blocks in the next turn input; the keep note for a driver with `compact_keep: false`; handoff with `EndSessionWithNote` (the note and the end in one write) and the new session only after `HandoffEnded(Ok)`, the `Restarted` room event only at `on_handoff_done`, the first turn with the note, the new row `restarted`; an abort of the core after `EndSessionWithNote` gives the handoff first turn at the next start; a failed handoff keeps the session; deliveries stay `pending` during each step; an exit during a step.
- **Depends on.** 2.1, 2.2.
- **Wave 3, size L. Live: no.**

### 3.2 Supervisor: adoption, session list, Edit, Start fresh

- **Goal.** The hook parts of design-m3 sections 9 and 10.1. The adoption rows themselves are in wave 0 (6.5, 9.3).
- **Read first.** design-m3 6.4, 6.5, 9, 10.1; design-m2 6.6 (the model list pattern).
- **Contract.** `due_apply_step`, `on_applied` (the reload of 6.4), `on_edited`, `on_start_fresh`; `sessions.rs` (`ListSessions`, `DescribeSession`, the filter, the cut of the first prompt); `actor::session::{apply, adopt_first_turn, start_fresh_first_turn}`; `commands/sessions.rs`.
- **Owns.** `supervisor/machine/session.rs`, `supervisor/actor/session.rs`, `supervisor/sessions.rs`, `commands/sessions.rs`, `tests/supervisor_sessions.rs`, `tests/m1_scenario.rs` (only the line of its own stub list, `STUBS_280`: make it `&[]`).
- **Do not touch.** The wave 0 glue files, `supervisor/turn_input.rs`.
- **Acceptance.** Machine tests for each row of 10.1. With FakeDriver: the list leaves out the sessions that the app knows (a session row, an `adopt_session`) and cuts the first prompt; `describe_session`; an adopt sends the adopt first turn with the instructions and the catch-up; a crash in the adoption turn sends it again; Edit applies the model, effort and preset before the next prompt; `set_model` to the default and `RestartNeeded` resume the same session with the new settings; Start fresh ends the session and sends the start-fresh first turn.
- **Depends on.** 2.1, 2.2.
- **Wave 3, size M. Live: no.**

### 3.3 UI: state and the approvals tray

- **Goal.** The UI state of design-m3 13.3 and the approvals tray of 13.4.
- **Read first.** design-m3 7, 13; design 8.3; design-m2 11.3.
- **Contract.** `UiState` additions, the controller calls of each new command, the event handling of 13.2, `ApprovalsTray` props, the mount of the tray, the drawer and the settings page in `App.tsx` and `RoomView.tsx`.
- **Owns.** `src/state/**`, `src/App.tsx`, `src/features/room/**`, `src/features/approvals/**`.
- **Do not touch.** `src/core/**` (wave 0), the other feature folders.
- **Acceptance.** Reducer tests: approvals add, replace, remove, resync; a room event with a known `id` replaces it; the transcript pages; the settings view. Tray tests: each field, the note as a warning, several open requests of one member, the three answers, the keys `A`, `D`, `Enter`, the arrow keys, a request that closes during a deny leaves the tray with the error text. The bundle builds (`pnpm bundle`) when a new dependency is added.
- **Depends on.** 0.1 (the fake core). A dev run needs 2.3.
- **Wave 3, size M. Live: no.**

---

## Wave 4

### 4.1 UI: members panel, transcript drawer, timeline and sidebar

- **Goal.** The parts of design-m3 13.4: members panel, drawer, timeline events, sidebar badge.
- **Read first.** design-m3 8.1, 8.2, 10, 13.4, 13.5; PRD 11.4, 11.5.
- **Owns.** `src/features/members/**`, `src/features/transcript/**`, `src/features/timeline/**`, `src/features/sidebar/**`.
- **Do not touch.** `src/state/**`, `src/features/agentForm/**`.
- **Acceptance.** The meter in each state (percent, tokens only, not reported, stale, queued, "runs when the room resumes", compacting). Compact dialog with the keep note for `compactKeep: false`. Each action shows only with its capability and its states. Stop turn in `running` and `needs_approval`. Start fresh with its confirmation. The drawer: folded input, tool calls, permission rows, bus tools styled apart, Load older, Message this agent. The timeline texts of each new room event, also the change of `after_tokens` and `FullAutoNotice`. The sidebar badge counts `needsApproval`.
- **Depends on.** 3.3.
- **Wave 4, size M. Live: no.**

### 4.2 UI: agent form, Existing session, settings page (closes #52)

- **Goal.** The agent form of design-m3 13.4 in its three modes, the Existing session tab, and the settings page of section 12.
- **Read first.** design-m3 9, 10.1, 12, 13.4, 13.5, 17 (decisions 4, 10, 11); PRD 11.6, 11.8; design-m2 10.
- **Owns.** `src/features/agentForm/**`, `src/features/wizard/**`, `src/features/settings/**`.
- **Do not touch.** `src/state/**`, `src/features/members/**`.
- **Acceptance.** The preset select with the provider text (the new meaning of Ask on Codex, the commit that asks in Edit in worktree), the Full auto badge, and the help of decision 10 (allow rules in the Claude settings of the user and of the repository also apply); the context policy and threshold with the range; new agents take the defaults (the moderator policy for the moderator); edit mode keeps the name and the provider read-only and lists the rules with Remove; Existing session lists sessions, accepts a pasted ID, shows another working directory, requires the confirmation, locks the worktree off, and for Codex says that the folder is trusted in the thread (decision 11); the settings page saves, shows the Full auto warning, and refuses a threshold out of range.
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
- **Acceptance.** New operations: a stop of a turn (its deliveries `done`), a crash while an approval is open, a compaction step with a crash, an Edit, a handoff with a crash after `EndSessionWithNote`. The M2 checks stay; each delivery ends `done` or `failed`; `seq` has no gap.
- **Depends on.** 2.3, 3.1, 3.2.
- **Wave 5, size S. Live: no.**
