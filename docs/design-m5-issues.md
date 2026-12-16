# M5 issue drafts

These are the drafts of the M5 issues of `docs/design-m5.md`, section 23 (17 coding issues). The owner decided the points of section 2.1 of that file on 15 December 2026. The orchestrator opens the issues on GitHub after the owner accepted the design PR and answered, or left as proposed, the points of sections 2.2 and 22. Each issue names the design sections that it builds. The rules of `AGENTS.md` and of the coder base apply to each one. Each issue is "Part of #378".

Common rules for each issue:

- Read `AGENTS.md`, then the design sections in "Read first", then the files you own.
- Edit only the files in "Owns". List any other file that you must edit at the top of the PR description, with the reason. A change of the wave 0 glue (`hub/mod.rs`, `hub/actor.rs`, `supervisor/mod.rs`, `supervisor/manager.rs`, `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `drivers/mod.rs`, `events.rs`, `command_list.rs`, `commands.rs`, `src/core/**`, `src/state/**`) waits for the orchestrator. The exceptions are the named parts of issues 2.2 and 3.3.
- Two files are shared in a wave: `tests/m1_scenario.rs` (each issue edits only its own `STUBS_M5_<issue>` line) and `docs/design-m5.md` (each issue changes only the contract that it builds). 0.1a and 0.1b own named parts of the same files and run one after the other.
- A contract change goes into `docs/design-m5.md` in the same PR (section 20 of that file).
- **The gate switch** (design-m5 9.5). Until issue 3.3, `HubOptions.gate` is false in the app and in each test of M1 to M4, and the hub then keeps each rule of M4. An issue of waves 1 and 2 builds its hub rule for `gate: true`, tests it with `spawn_hub_with` (or the switch of `CoreConfig`), and keeps each test of M1 to M4 green with no change of its assertions. Issues 1.3, 2.3 and 3.3 name the test files that they may change.
- Each test uses `FakeDriver`, a stand-in CLI or a stand-in panel. Never run the real `claude` or `codex` CLI unless the issue says "Live: yes" and the owner approved the run. Never read or write the real data directory or `~/Library/Application Support`.
- No provider name in `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`, `catalog/`, `notify/`, `export/`, `src/features/`, `src/state/`. No model name in Rust source.
- Every routing rule of design-m5 4.1 and every guardrail of design-m5 16 has a unit test with the rule in its name.
- A result of a live run goes into a public file only after the scrub of design-m4 11.2 (home folder, user name, host name, e-mail, plan values, IDs).
- Each UI text is the exact text of design-m5 15. A new text that the design does not give goes into the PR description for the owner.
- The PR says `Closes #N` and cites the PRD and design sections.

---

## Wave 0

### 0.1a M5 contracts A: model types, bindings, the migration, store signatures, the catalog field, `FakeDriver` knobs

- **Goal.** The types, the schema and the fake knobs that each later issue builds on. No M5 behaviour.
- **Read first.** design-m5 sections 2, 4.2, 4.3, 6, 8, 14, 19.2, 20; design-m4 section 16 and issue 0.1a of `docs/design-m4-issues.md` (the pattern to copy); the module documentation of `store/mod.rs` (the migration rules).
- **Contract.**
  - `model/`: each type, field, value and constant of design-m5 6.1, 6.2 and 6.3, with the ts-rs derive and `serde(default)` for each new field: `MessageKind::Decision`, the three new `DecisionAction` values, `WaitReason`, `RoomEventKind::{ModeratorSet, GateNotice}`, the two `RoomSettings` fields with their limits, the constants, `NewRoom.moderator`, `NewModerator`, `ModeratorSettings`, `NewRoom::upgraded` (**for real**, with tests: a spec with a marked agent, with none, an M5 spec, a spec with two marked agents takes the first), `DecisionDraft` (the three new variants replace `Route` and `Dismiss`), `PostReceipt.{waiting, notice_seq}`, `RoutingDecisionView.notice_seq`, `RoomSummary.{waiting, moderator_turns, turns_used}`, `MemberView.{decisions_only, prompt_bytes}`, `ProviderStatus.moderator_default`; the rows `RoutingDecision.notice_seq`, `Member.roster_at`, `Member.replace_count`, `Room.moderator_turns`, and `replace_count` of the session row. Run `pnpm bindings`.
  - The migration of design-m5 8.1 (`pnpm migration:new m5_moderated`), **for real**, with its tests in `store/mod.rs`: the five columns, the `roster_rev` and `roster_at` update, the `gate_notice` event, and "a database of each earlier migration opens and keeps each `routing_state`, each delivery and each member row" (build the earlier database with the migrator stopped before this migration).
  - `store/rows.rs`: the row mappers read the new columns. `store/supervisor.rs`: the open of a session writes `sessions.replace_count` from the member row (**for real**; it is 0 for each member until issue 2.1). `store/hub.rs`, `store/read.rs`: each signature of design-m5 8.2 as a stub that returns `StoreError::NotImplemented`. The M2 `decide` and `append_reply` stay until issue 1.1.
  - `catalog/`: the optional key `moderatorDefault` (design-m5 14) in the schema and in `ProviderEntry`, with the limits of the catalog (the model ID length, a known effort). `providers.json` does not change (issue 5.2 adds the values). `cli_env/service.rs`: the fill function copies it into `ProviderStatus.moderator_default`.
  - `FakeDriver`: `FakeStep::DecideEach`, `FakeDecision`, `FakeControl::set_decision`, with the default "allow each gate item" for a member that is the moderator (design-m5 19.2). The fake finds the gate items of a prompt with the reference parser of the tests, by the header text `waits for your decision`; until issue 1.3 no input has that text, so the knob does nothing in the M1 to M4 tests.
  - The smallest edits that keep the tree compiling and each M1 to M4 test green: `hub/moderation.rs` (`decide` maps `Redirect` to the M2 route path with the reason as the note, `Refuse` to the M2 dismiss path, and answers `NotImplemented` for `Allow`), `bus_mcp/tools.rs` (`route` and `dismiss` build the new variants), `src/features/timeline/Controls.tsx` (the forms send `redirect` and `refuse`), and each exhaustive `match` or record over a changed enum in `src/features/**` (a label only).
- **Owns.** `src-tauri/migrations/<timestamp>_m5_moderated.sql`, `model/**`, `src/bindings/**`, `store/mod.rs`, `store/rows.rs`, `store/supervisor.rs` (the `replace_count` write only), the signatures in `store/hub.rs` and `store/read.rs`, `catalog/**`, `cli_env/service.rs` (the fill function only), `drivers/fake.rs`, `drivers/fake/tests.rs`, `hub/moderation.rs` (the `decide` match only), `bus_mcp/tools.rs` (the two builders only), `src/features/timeline/Controls.tsx` and its test (the draft variants only), the label edits in `src/features/**`, `tests/catalog_builtin.rs`, `docs/design-m5.md`.
- **Do not touch.** Each part that 0.1b owns. `providers.json`, `docs/drivers.md`, the PRD, `AGENTS.md`.
- **Acceptance.** `pnpm check` passes; `pnpm bundle` passes; CI passes on Linux. Each M1 to M4 test passes with no change of its assertions, except the schema tests of `store/mod.rs` that compare a full column list. The bindings test sees one file for each new type. The migration tests pass. The built-in catalog still parses, and a catalog with `moderatorDefault` parses.
- **Depends on.** The design PR merged.
- **Wave 0, step 1, size M, high risk. Live: no.**

### 0.1b M5 contracts B: hub commands, errors and hooks, the gate switch, `member_replaced`, `deny_requests`, commands, UI state

- **Goal.** The contracts of the hub, the supervisor and the UI boundary, with stubs, so that the issues of waves 1 to 5 fill only their own files. No M5 behaviour, except the parts named "for real" below.
- **Read first.** design-m5 sections 5.1, 6.4, 9, 10.1, 10.2, 13.4, 15.7; design-m4 8.3 (`forget_room`: the pattern of a wait outside the loop of the manager); the merged PR of 0.1a.
- **Contract.**
  - `hub/mod.rs`: `HubCommand::SetModerator`, the changed `Decide`, each new `HubError` of design-m5 9.4 with its exact text, `SupervisorLink::member_replaced`, `ItemRouting::Waits` in place of `NeedsRouting` (with `Addressee` and `Cut`), `RosterEntry.prompt`, `ClaimFacts.is_moderator`, `HubHandle::set_moderator`.
  - `HubOptions.gate` and the same switch in `CoreConfig`, false in `spawn_hub` and in `state::start` (design-m5 9.5).
  - `hub/actor.rs`: the dispatch of `SetModerator`; **the moderator row of a create, for real**: `Hub::create_room` writes the row of design-m5 13.2 from `spec.moderator` when it is present (no `cwd`, no worktree, the preset Ask, the role `moderator`), and `seen` and `roster_at` as for each agent; the hook calls of the post flow in the order of design-m5 5.1 (`guardrails::check_waiting` and `check_refused_resend` after the duplicate check, `routing::route` with the switch, `moderation::wait_reason` for the receipt); the claim flow fills `ClaimFacts.is_moderator`; the finish flow calls `moderation::escalate_failed` and, **for real**, `add_moderator_turn` for a counted turn of the moderator; `RoomSummary` gets `waiting`, `moderator_turns` and `turns_used` **for real** (`Store::waiting_count` is built here, not a stub).
  - Stubs: `moderation::{set_moderator, wait_reason, escalate_failed}` (`NotImplemented`, `None`, nothing), `guardrails::{check_waiting, check_refused_resend}` (`Ok`), the `gate` argument of `routing::route` (ignored: the M2 rules). `hub/batch.rs` and `supervisor/turn_input.rs` compile with `Waits` and keep the M2 text.
  - `supervisor/`: **`member_replaced`, for real** in `mod.rs` and `manager.rs` (stop the actor with `end_session: true`, wait for its end in a task of its own, start a new actor; never a wait in the loop of the manager; a second call while the first runs joins it). Tests: the new actor starts only after the old task ended; an actor of another member still runs; the member is not started two times. `MachineSetup.deny_requests` (the actor sets `false` until issue 2.2) and the hook call `approval::on_request_denied` in `machine/mod.rs` with a stub. The start fact of design-m5 10.2: an open session row with a lower `replace_count` than its member row is ended at the start of the actor, and a new session starts (**for real**, with a test that sets the two counts).
  - Commands: `set_moderator { roomId, moderator }` in `command_list.rs`, `commands/members.rs` and `src/core/commands.ts` (a thin call); `decide_message` with the new type.
  - `src/state/`: the controller call `setModerator`, the new fields of `RoomSummary` and `MemberView` in `UiState` (the reducers already replace whole views), the room events `moderator_set` and `gate_notice` with a plain text until issue 3.2.
  - So that the app works at each merge: `src/features/wizard/draft.ts` sends `moderator` with the defaults of design-m5 13.3 (no UI: the name `moderator`, the first usable provider, the default prompt); `src/features/agentForm/AgentForm.tsx` no longer shows the Moderator check box, and the wizard no longer moves it.
  - `tests/m1_scenario.rs`: `M5_STUB_FILES` with one `STUBS_M5_<issue>` list for each later issue that fills a stub.
- **Owns.** `hub/mod.rs`, `hub/actor.rs`, the stubs in `hub/{moderation,lifecycle,members,guardrails,routing,batch}.rs`, `store/read.rs` (`waiting_count`), `supervisor/mod.rs`, `supervisor/manager.rs`, `supervisor/machine/mod.rs`, `supervisor/machine/approval.rs` (the stub), `supervisor/actor/mod.rs`, `supervisor/turn_input.rs` (the variant name only), `state.rs` (the switch), `command_list.rs`, `commands/{members,moderation}.rs`, `src/core/**`, `src/state/**`, `src/features/wizard/draft.ts` and `Wizard.tsx` (the default moderator and the removed moderator hints only), `src/features/agentForm/AgentForm.tsx` (the check box only), `tests/m1_scenario.rs`, `docs/design-m5.md`.
- **Do not touch.** `model/**` (a missing type goes back to the orchestrator). `docs/drivers.md`, the PRD, `AGENTS.md`.
- **Acceptance.** `pnpm check` passes; `pnpm bundle` passes; CI passes on Linux. Each M1 to M4 test passes with no change of its assertions, except the UI tests of the removed check box. The tests of `member_replaced`, of the start fact and of the room counts pass. Each stub returns `NotImplemented` or the M4 behaviour. A room that the wizard makes has the moderator row of design-m5 13.2, and a spec with no `moderator` still makes a room (the switch is off). Until issue 2.2, such a moderator starts in the repository path of the room, on Ask, with the tray: say so in the PR.
- **Depends on.** 0.1a merged.
- **Wave 0, step 2, size L, high risk. Live: no.**

### 0.2 Live checks L1 to L4

- **Goal.** Replace each "not tested" of design-m5 10.1, 12.2 and 18 with a tested answer on the current CLI versions.
- **Read first.** design-m5 10.1, 12.2, 18, 19.4; `docs/drivers.md` "Permissions (#7)", "Permissions (#12)", "Repository trust (#370)", "Codex item kinds (#374)", "M4 live checks (#315)"; `tests/live_m4_checks.rs` and `tests/live_common/` (the pattern).
- **Contract.** None. A result that differs from the design goes into the PR description as a proposed design change, and the orchestrator changes the design before wave 1 or wave 2 starts.
- **Build.** `tests/live_m5_checks.rs` with the groups `l1`, `l2`, `l3` and `l4` (`AICHATROOMS_LIVE_M5_GROUPS`, the rules of `live_common::groups`), a hard cap of 8 real turns. Each group uses the drivers of `develop` with a launch config that the test builds, and a raw config key where a driver lacks it (L3). The bus of the test lists a stand-in `allow` tool for L1 and L2. `docs/drivers.md`: a new section "M5 live checks" with each result, the CLI versions, the turn count and "Not tested" for what stays open; the decision line in "Codex item kinds (#374)".
- **Owns.** `tests/live_m5_checks.rs`, `docs/drivers.md` (the new section and the #374 line), new fixtures under `tests/fixtures/` (scrubbed), `AGENTS.md` (the command of the new file in "Live tests").
- **Do not touch.** Product code, the design files.
- **Acceptance.** L1 and L2 record: the session starts in a folder that is not a git repository; the agent calls the bus tool; the permission request for a file write comes, the deny with the reason of design-m5 10.1 is answered at once, and the turn ends with no hang (and for Codex: what the turn does when the sandbox blocks a write with no request). L3 records: the answer of `thread/start` to each of the three keys (accepted, ignored or an error), the tool list or the items of the turn with the keys and with no key, and which key is sufficient. L4 records: the start with a card of about 130 KiB on each CLI, the context tokens of the first turn, and the answer about the roster. No process left; the CLI settings files unchanged; no personal data in the commit.
- **Depends on.** The owner's approval of 8 real turns.
- **Wave 0 (runs next to 0.1a and 0.1b), size M. Live: yes (8 turns).**

---

## Wave 1

### 1.1 Hub and store: the gate

- **Goal.** design-m5 sections 4, 5 and 16 in the hub and the store, behind the gate switch.
- **Read first.** design-m5 sections 3, 4, 5, 8.2, 9, 16, 17, 19 (the rows "Routing rules", "The gate", "Guardrails", "Store"); design-m2 5.3 to 5.5 (the M2 flow that this issue changes), 4.2; design 3.3 and 4.1 (the post, the claim, the finish); PRD 7.
- **Contract.** For `gate: true`: `routing::route` with the rules of 4.1; `guardrails::{check_waiting, check_refused_resend, claim_gate}` (the turn limit of the moderator, no slot for it); `moderation::{decide, wait_reason, after_finish, escalate_failed, on_deadline}` (each check of 5.3 in its order, the notice of 5.4, the re-flag with its wake, the second finish, the failed gate delivery, the three starts of the deadline); Continue (section 16); `HubWriter::decide_gate` in one transaction; `claim_deliveries` with the two limits of 5.2; `finish_inputs` and `reflag` (4.3); `Store::{waiting_of, undecided_of, refused_of}`; `templates/notice.txt` with each text of 5.4. For each switch value: `validate_draft` refuses the kind `decision`. For `gate: false`: each M4 rule stays, with the M2 code of `decide`, `append_reply` and the reply decision (issue 3.3 removes them).
- **Owns.** `hub/routing.rs`, `hub/moderation.rs`, `hub/guardrails.rs`, `hub/validate.rs` (the draft checks only), `store/hub.rs` (not the two writes of 1.3, not the member writes of 2.1), `store/read.rs`, `templates/notice.txt`, `tests/hub_gate.rs` (new), `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** `hub/actor.rs`, `hub/mod.rs`, `hub/batch.rs` (1.3), `hub/lifecycle.rs`, `hub/members.rs` (2.1), `bus_mcp/**` (2.3). The test files of M1 to M4 (3.3).
- **Acceptance.** With `gate: true`: one test with the name `rule_N_…` for each rule of 4.1 and each sender and recipient case of the test plan; the routing property of the test plan; one test for each check of 5.3 with its error, in the order of the checks; `allow`, `redirect` and `refuse` by the moderator and by the human; the notice (fields, `seq`, delivery, a removed sender, each text); the order rule; the moderator as a target of the human; each row of 5.5; the receipt in each case; each row of section 16 with the test name of its table. Store: a fault trigger at each write of `decide_gate` leaves no row; the claim limits. With `gate: false`: each M1 to M4 test passes with no change. No rule reads the supervisor or a driver.
- **Depends on.** 0.1a, 0.1b.
- **Wave 1, size L, high risk. Live: no.**

### 1.2 Codex driver: the helper agents off

- **Goal.** design-m5 section 18.
- **Read first.** design-m5 18; `docs/drivers.md` "Codex item kinds (#374)" and "M5 live checks" (L3); `drivers/codex/protocol.rs` (`thread_params`), `drivers/codex/parser.rs` (the item kinds).
- **Contract.** The keys of section 18 (or the set that L3 found sufficient: then change section 18 in this PR) in the `config` of `thread/start` and `thread/resume`, on each preset. The interrupt and the `Error` event at a `collabAgentToolCall` item with the tool `spawnAgent`. The doc comment of `drivers/codex/driver.rs` lists the keys.
- **Owns.** `drivers/codex/**`, `tests/codex_driver.rs`, `tests/fixtures/codex-*/**` (replays only).
- **Do not touch.** `drivers/mod.rs`, `docs/drivers.md` (new facts go into the PR description).
- **Acceptance.** `thread_start_params_have_the_shape_of_drivers_md` and the resume test hold the keys on each preset. A replay with a `spawnAgent` item gives `turn/interrupt`, the error event and a stopped turn; a `collabAgentToolCall` item with another tool gives no interrupt. Each other Codex test passes.
- **Depends on.** 0.1a, 0.2 (L3).
- **Wave 1, size S. Live: no.**

### 1.3 The card and the turn input: full prompts and the gate forms

- **Goal.** design-m5 sections 11 and 12: the two card templates, the member blocks with the card marker, the gate item forms, the `[member prompts]` blocks, the delta.
- **Read first.** design-m5 5.2, 6.4, 11, 12; design 4.2 (the marker rule, the reference parser); design-m2 7 (the revisions, the M2 forms); design-m3 8.5 and 11.5 (`ResetSeen`, the `[you]` block); PRD 7.4, 8.3, 8.4, 12.
- **Contract.** `templates/protocol_card.txt` and `templates/moderator_card.txt` equal the M5 blocks of PRD 8.3, and this PR replaces the two card blocks of PRD 8.3 that the tests read (the first block, and the block after "The moderator's card adds:") with the M5 blocks that follow them (design-m5 21). The example of PRD 7.4 stays. `card.rs`: the placeholders of 11.1, the card marker (random, grown while a text of the card holds it), the member blocks. `turn_input.rs`: each form of 11.3 (the first line, the header of a gate item, the cut, the last line, the `[member prompts]` line and blocks), and the reference parser of the tests reads each one. `hub/batch.rs`: `ItemRouting::Waits` with `to`, `depth` and `cut`; `RosterEntry.prompt` by the rule of 12.3; `roster_at` and `seen`.
- **Owns.** `templates/protocol_card.txt`, `templates/moderator_card.txt`, `supervisor/card.rs`, `supervisor/turn_input.rs`, `hub/batch.rs`, `store/hub.rs` (only the `roster_rev` and `roster_at` writes of `add_member` and `edit_member`, design-m5 12.3; merge after 1.1), the PRD (the card blocks of 8.3 only), and the tests of M1 to M4 that compare the card text, a turn input text, or the roster revision after a prompt edit (list each one in the PR: only the expected text or revision changes).
- **Do not touch.** `hub/moderation.rs`, each other part of `store/hub.rs` (1.1).
- **Acceptance.** The template tests compare the templates with PRD 8.3. A prompt that holds `<<<`, a copy of a member block line, or the card marker of an earlier render stays inside its block (the reference parser). Each form of 11.3 is exact, also for one and for more gate items and prompts. The cut is at a character boundary, and only for a gate item. The delta: after a prompt edit of B, the next input of A has the block of B only, one time; a retry with no attempt brings it again; after `ResetSeen` the input has each change since the card; a steer batch has none. The first turn of an adopted session holds each prompt. The fake knob `DecideEach` finds the gate items of an input.
- **Depends on.** 0.1a, 0.1b.
- **Wave 1, size M, high risk. Live: no.**

---

## Wave 2

### 2.1 Hub: exactly one moderator, the prompt limit, templates

- **Goal.** design-m5 section 13 in the hub, the store and the commands, and the limit of 12.2.
- **Read first.** design-m5 8.2, 9.1, 12.2, 13, 16 (the removed members); design-m2 5.7, 10; design-m3 10.1; PRD F1, F2, 11.6.
- **Contract.** The checks of `CreateRoom` (the row of 13.2 is built by 0.1b; with the gate switch on: `ModeratorRequired`, and the refusal of a marked agent; the name of the moderator against the names of the agents; 1 to 11 agents with a moderator); `AddMember`, `RemoveMember` and `EditMember` by the table of 9.1 with the switch on, and by the M4 rules with it off; `SetModerator` in both cases of 13.4 with `HubWriter::set_moderator` in one transaction, the armed messages, the deadlines, the event and the signal; `RosterTooLarge` at the four commands, and a room over the limit takes an edit that does not make it larger; `prompt_bytes` and `decisions_only` of `MemberView`; `room_template` and `get_template` with `NewRoom::upgraded`; `save_template` accepts a spec with no moderator; `delete_worktree` for a replaced moderator (13.4).
- **Owns.** `hub/lifecycle.rs`, `hub/members.rs`, `hub/validate.rs` (the room and member checks only), `store/hub.rs` (`create_room`, `add_member`, `edit_member`, `set_moderator` only), `store/templates.rs`, `commands/{members,rooms,templates,worktrees}.rs`, `tests/hub_moderator.rs` (new), `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** `hub/moderation.rs` (the gate), `hub/actor.rs`, `supervisor/**`.
- **Acceptance.** One test for each row of 13.1. `SetModerator`: a room with none (the row, each waiting message armed with a gate delivery and a deadline, `ModeratorSet`, `member_added`); a replace (the same row with the new provider, `cwd` empty, the preset Ask, `joined_seq`, the catch-up, `replace_count + 1`, `member_replaced`, an `in_turn` gate delivery stays for the return of the old turn); a wrong name; a closed room. The edit rules of the moderator. The prompt limit at each command, at the limit and one byte over. A template of an earlier version with a marked agent, and with none. Each M1 to M4 test passes with the switch off.
- **Depends on.** 1.1.
- **Wave 2, size M, high risk. Live: no.**

### 2.2 Supervisor: the launch of the moderator, the deny, the replace

- **Goal.** design-m5 section 10.
- **Read first.** design-m5 10, 13.4, 13.6, 17; design-m3 6.3, 7.3 (the approval flow, the hook files); design-m4 20 (the trust in the launch settings); `docs/drivers.md` "M5 live checks" (L1, L2); the PR of 0.1b (`member_replaced`, the start fact).
- **Contract.** For a member with `is_moderator` and no `cwd`: the folder `<scratch folder>/moderator` made at each start, the preset Ask, `RepoTrust` not trusted, no worktree step; `MachineSetup.deny_requests: true`. `approval::on_request_denied`: `Deny` with `MODERATOR_DENY_REASON` at once, no `approvals` row, no state `needs_approval`, the transcript row with `by: app`. A moderator with a `cwd` starts as an agent. The replace: the first turn of the new session is the catch-up of the last 20 messages; the inputs of the stopped turn return with no attempt.
- **Owns.** `supervisor/actor/**` (in `actor/mod.rs` only the launch job: the folder, the trust and the worktree step of a moderator, and the value of `deny_requests`), `supervisor/machine/approval.rs`, `supervisor/manager.rs` (the replace part only), `tests/supervisor_moderator.rs` (new), `tests/m1_scenario.rs` (its stub list line only).
- **Do not touch.** `supervisor/machine/mod.rs`, `supervisor/mod.rs`, `supervisor/card.rs`, `supervisor/turn_input.rs`, the drivers.
- **Acceptance.** With `FakeDriver`: `launches()` of an M5 moderator shows the folder, Ask and not trusted on each start and each resume, and no git run; the folder is inside the scratch folder of the member and goes with Delete room. A `PermissionRequest` step gets `AnswerPermission(id, Deny)` with the reason, with no tray event, and the turn ends. A moderator of an earlier version gets the tray. Replace with a turn that runs: the old driver stops, each gate delivery is `pending`, the new driver is of the other fake provider, the first prompt is the catch-up, the second holds each waiting message. A stop of the core between the commit of the replace and the new session: the next start ends the old session row (its `replace_count` is lower) and starts a new session. The machine termination property runs with `deny_requests`.
- **Depends on.** 0.1b, 0.2 (L1, L2). When L1 or L2 differs from design-m5 10.1, the orchestrator changes 10.1 first.
- **Wave 2, size M, high risk. Live: no.**

### 2.3 Bus tools: `allow`, `redirect`, `refuse`, `send`, `members`, `read_log`

- **Goal.** design-m5 section 7.
- **Read first.** design-m5 7, 9.4; design 5.2, 5.3 (the tool rules and error texts); design-m2 8; PRD 9.
- **Contract.** The tool list of the moderator and of each agent; the three schemas and descriptions of 7.2 (a test reads them from `docs/design-m5.md`, as the M2 test reads `docs/design-m2.md`); `route` and `dismiss` are unknown tools; `send` with `waiting` and its new description; `members` with `moderator` and `prompts`; `read_log` with `withheld` (7.4). With the gate switch off, `redirect` and `refuse` run the M2 route and dismiss of the hub, and `allow` gets the error of the hub.
- **Owns.** `bus_mcp/**`, and the M2 tests of the tools `route` and `dismiss` in `tests/` that call them over the bus (list each one in the PR: the scenario tests of M2 to M4 that script `route` change to `redirect` with a reason).
- **Do not touch.** `hub/**`, `drivers/fake.rs`.
- **Acceptance.** `tools/list` for the moderator, an agent, and a failed read (each tool). Each schema refuses an unknown field, a missing reason and an empty reason. Each error of 7.2 has the text of 9.4. A second `allow` after a lost answer gets `AlreadyDecided`. `send` result in each `waiting` case. `members` with and without prompts. `read_log`: the body of a waiting and of a refused message is withheld for another agent, and given to the sender and to the moderator; a redirected message is a normal row. Each tool answers in less than the M1 limit.
- **Depends on.** 1.1.
- **Wave 2, size M. Live: no.**

---

## Wave 3

### 3.1 UI: the agent dialog, the member cards, Add, Edit, Replace

- **Goal.** design-m5 15.2: one dialog for the agent form, the member cards with the basic data, and the moderator card.
- **Read first.** design-m5 13.4 to 13.7, 15 (the head), 15.2, 15.7; design-m4 14.3 (the modal dialog as built); `src/features/roomSettings/Modal.tsx`; `src/features/agentForm/**`, `src/features/members/**`; PRD 11.4, 11.6.
- **Contract.** `AgentDialog` (both kinds of 15.7) on `Modal`: each row of the table of 15.2 with its title, fields, buttons and first focus; the discard question; busy; an error in the dialog. `AddAgent` and `EditAgent` open the dialog (no inline form). The member card of the table of 15.2, the order of the list, "More", the moderator card with "Replace", "No repository access." and the warning of an earlier moderator. The size line of the prompts. The role select with no `moderator`.
- **Owns.** `src/features/agentForm/**`, `src/features/members/**`, `src/features/roomSettings/Modal.tsx` and the dialog rules of `roomSettings.css` (a wide form of the dialog only).
- **Do not touch.** `src/state/**`, `src/core/**`, `src/features/wizard/**` (4.1: until then the wizard keeps its inline form).
- **Acceptance.** UI tests: each use of the dialog (the title, the first focus, Tab stays inside, Escape, the discard question, busy, the error); the page is `inert` while it is open; the focus returns to the button that opened it. Add agent, Edit and Replace send the commands of today and `setModerator`. The card of an agent, of an M5 moderator and of an earlier moderator; "Remove" is absent for the moderator. No provider name in the files; no `window.confirm`. `pnpm bundle` passes (the strict content security policy).
- **Depends on.** 2.1.
- **Wave 3, size L. Live: no.**

### 3.2 UI: the timeline of the gate, the banners, the composer, the sidebar, the room limits

- **Goal.** design-m5 15.3 to 15.6, without the settings page.
- **Read first.** design-m5 4.2, 5.6, 15.3 to 15.6, 17; design-m2 11.5 (the M2 routing controls); `src/features/timeline/**`, `src/features/room/**`; PRD 11.1 to 11.3.
- **Contract.** Each row of the table of 15.4 with its exact text; `GateControls` ("Deliver", "Redirect…", "Dismiss…") in place of `RoutingControls`; the notice row; the room events `moderator_set` and `gate_notice`; the two banners and the count of 15.3 (the banner button opens the moderator dialog of 3.1 through a prop of `RoomView`); the sidebar badge and "No moderator"; the composer text and the kind select; the cost line; the two limits and the new label in the room settings dialog.
- **Owns.** `src/features/timeline/**`, `src/features/room/**`, `src/features/composer/**`, `src/features/sidebar/**`, `src/features/roomSettings/**` but `Modal.tsx`.
- **Do not touch.** `src/features/members/**`, `src/features/agentForm/**` (3.1), `src/state/**`.
- **Acceptance.** UI tests: each message state of 4.2 gives its text; each moderator state gives its wait text; the three actions send the three drafts; "Deliver" is disabled for a message that names no active agent; an error of the hub shows under the buttons; a decided message of M2 to M4 keeps its line; the notice row; the banners in each case of 15.3 and none in a closed room; the count and its jump; the sidebar; the limits with their ranges. No provider name; no `window.confirm`.
- **Depends on.** 2.1, 2.3. The banner prop needs the dialog of 3.1: until 3.1 merges, the button calls a prop that the app does not bind.
- **Wave 3, size M. Live: no.**

### 3.3 The gate on: remove the switch, and change the tests and the property models of M1 to M4

- **Goal.** The gate is on in the app and in each test. No code path has the M2 routing rules after this issue.
- **Read first.** design-m5 4, 5, 9.5, 13.1, 19, 19.2; the PRs of 1.1, 2.1 and 2.3; `tests/hub_property.rs` (the M1 to M4 models); `tests/common/`.
- **Contract.** `HubOptions.gate`, the switch of `CoreConfig` and each `gate: false` branch of the hub go away, with the M2 code that only they call (`decide`, `append_reply`, the reply decision, `moderator_removed`). Each test of M1 to M4 runs with the M5 rules: each test room has a moderator (a helper of each harness adds it; a fake moderator allows each gate item by the default of 0.1a); a test that sends from an agent to an agent gets the turn of the moderator in its flow and in its counts; a test of a rule that M5 removed (rule 4 and 5 of M2, `route`, `dismiss`, the reply decision, the removal of the moderator) changes to the M5 rule or goes, and the PR lists each one with its reason. The M1 to M4 models of `tests/hub_property.rs` learn the rules of 4.1 and 5 so that their properties hold (the M5 operations are issue 4.3).
- **Owns.** `hub/**`, `store/hub.rs` and `state.rs` (the removal of the switch and of the M4 branches only), each file under `src-tauri/tests/` of M1 to M4 (`hub_*.rs`, `m1_scenario.rs` to `m4_scenario.rs`, `supervisor*.rs`, `export.rs`, `notify.rs`, `ipc.rs`, `hub_property.rs`), the test modules under `src-tauri/src/` that make rooms, `tests/common/**`.
- **Do not touch.** A product rule. A test must change because the rule of the design changed, never to hide a failure: a failure that the design does not explain goes to the orchestrator as a bug of 1.1, 2.1, 2.2 or 2.3.
- **Acceptance.** `pnpm check` passes with no switch in the tree (a test searches `src-tauri/src` for the field). The PR description has a table: each changed test file, the count of changed tests, and the reason class (a moderator in the room; a turn of the moderator in the flow; a removed rule). No test of a guardrail, of the crash recovery or of `seq` lost its assertion. The property tests of M1 to M4 run their default case counts.
- **Depends on.** 2.1, 2.2, 2.3 (and 1.2, 1.3 merged).
- **Wave 3, size L, high risk. Live: no.**

---

## Wave 4

### 4.1 UI: the wizard step, the agent rows, templates, the settings row

- **Goal.** design-m5 15.1 and the settings part of 15.6.
- **Read first.** design-m5 13.2, 13.3, 14, 15.1, 15.6, 15.7; design-m4 9 (the role default fill); `src/features/wizard/**`, `src/features/settings/**`, `src/features/templates/**`; PRD F1, 11.8.
- **Contract.** The step "2. Moderator" with its summary row and the dialog of 3.1; the start values by the three steps of design-m5 14 (`ProviderStatus.moderatorDefault`); the agent step as summary rows with "Add agent", "Edit" and "Remove" through the dialog; `WizardDraft.moderator`; `checkDraft` with the texts of 15.1; a template fills the moderator, and a template of an earlier version with no moderator gets the defaults; the new default prompt of the role `moderator`; the row "Moderator (each new room)" and the three hints of 15.6; the two limits in "Defaults for new rooms" and in the guardrails step.
- **Owns.** `src/features/wizard/**`, `src/features/settings/**`, `src/features/templates/**`, `src/features/agentForm/rolePresets.ts` (the moderator prompt only; tell 3.1 if it is still open).
- **Do not touch.** `src/features/agentForm/AgentDialog.tsx`, `src/state/**`.
- **Acceptance.** UI tests: a new wizard has a moderator with the defaults and can start with no edit of it; each start value step of design-m5 14; no usable provider is an error; the name clash; the prompt size error; a room starts with 1 to 11 agents; the rows open the dialog and take its result; a template of M5 and of an earlier version; "Save as template" keeps the moderator; the settings row saves the role default that the wizard then uses. `pnpm bundle` passes.
- **Depends on.** 3.1 (the dialog), 0.1a (`moderatorDefault`).
- **Wave 4, size M. Live: no.**

### 4.2 The M5 scenario test

- **Goal.** design-m5 19.3: the "done when" with `FakeProvider`.
- **Read first.** design-m5 19.2, 19.3, 19.5; `tests/m4_scenario.rs` and `tests/common/` (the pattern).
- **Contract.** `tests/m5_scenario.rs` with the ten steps of 19.3. A step that finds a product bug goes to the orchestrator: this issue changes no product code.
- **Owns.** `tests/m5_scenario.rs`, `tests/common/**`, `tests/fixtures/m4-database/**` (the SQL of step 10).
- **Do not touch.** Product code, `tests/hub_property.rs`.
- **Acceptance.** Each step of 19.3 asserts what its text says, with the stored rows and with the prompts that the fakes got. The test ends with no live task and no violation of the fake. It runs in less than 60 s.
- **Depends on.** 3.3, 1.2, 1.3.
- **Wave 4, size M. Live: no.**

### 4.3 The M5 operations and invariants of the property test

- **Goal.** design-m5 19.1.
- **Read first.** design-m5 4, 5, 13.4, 16, 19.1; `tests/hub_property.rs` (the M2 model, the fault and split triggers); `AGENTS.md`, "Tests".
- **Contract.** The model `Model5` and the test `m5_operations_keep_the_gate_the_decisions_and_the_deliveries_correct`: each operation of the table of 19.1, each of the eight invariants, checked after each operation or after the drain as 19.1 says. New split triggers for a stop of the hub inside `decide_gate` and `set_moderator`.
- **Owns.** `tests/hub_property.rs`.
- **Do not touch.** Product code.
- **Acceptance.** The test runs 128 cases by default (`HUB_PROPERTY_CASES` as today). A change that breaks one invariant fails it: the PR description shows, for each invariant, one mutation of the hub or the store that the test caught (run locally, not committed). The M1 to M4 properties still run.
- **Depends on.** 3.3.
- **Wave 4, size M, high risk. Live: no.**

---

## Wave 5

### 5.1 The live test of M5 and the "done when"

- **Goal.** design-m5 19.4 (the live test) and 19.5.
- **Read first.** design-m5 19.4, 19.5; `tests/live_m4.rs`, `tests/live_common/`; `docs/drivers.md` "The M4 live test (#332)" (the record to copy); `AGENTS.md`, "Live tests".
- **Contract.** `tests/live_m5.rs` with the five steps of 19.4 and a hard cap of 20 real turns. `docs/drivers.md`: the section "The M5 live test" with the runs. The PRD: the state of M5 after the run. `AGENTS.md`: "Current state" and the command of the test.
- **Owns.** `tests/live_m5.rs`, `tests/live_common/**`, `docs/drivers.md`, the PRD (the state lines of M5 only), `AGENTS.md` ("Current state" and "Live tests").
- **Do not touch.** Product code.
- **Acceptance.** Without `AICHATROOMS_LIVE_TESTS=1` the test prints "skipped" and starts no process. With it, and after the owner approved the run: each step passes with a moderator of each CLI; the test prints its turn count; no process is left; the settings files of the CLIs did not change. The record is scrubbed.
- **Depends on.** Each other issue.
- **Wave 5, size M. Live: yes (about 17 turns).**

### 5.2 Export, README and the catalog suggestion of the moderator model

- **Goal.** The export shows the M5 rows, the README says what a moderated room is, and the catalog holds the suggestion of design-m5 14.
- **Read first.** design-m5 3, 12.1, 14; design-m4 8.1; `README.md`.
- **Contract.** `export/`: the decision actions `allow`, `redirect` and `refuse` with the reason and the notice number in both formats, and the kind `decision`. `README.md`: one section "Moderated rooms" with the rule of the gate, the cost table of design-m5 3 in short form, and what to do with a room of an earlier version. `providers.json`: `moderatorDefault` for each provider. The PR names the two model IDs, how the vendor describes them, and the model lists of the day; the owner confirms them in the review.
- **Owns.** `export/**`, `tests/export.rs`, `README.md`, `src-tauri/providers.json`, `tests/catalog.rs`.
- **Do not touch.** `catalog/**` (the schema is 0.1a).
- **Acceptance.** The export tests cover a room with each decision. The catalog tests pass with the values. A wizard test of 4.1 that uses the built-in catalog still passes.
- **Depends on.** 3.3.
- **Wave 5, size S. Live: no.**
