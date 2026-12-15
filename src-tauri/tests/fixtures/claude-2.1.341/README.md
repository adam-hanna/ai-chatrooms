# Claude Code 2.1.341: permission fixtures

The live checks of M3 (issue #271, `src-tauri/tests/live_m3_checks.rs`) recorded these runs on 11 December 2026, on a subscription login, with the model `haiku` and the effort `low`. `docs/drivers.md`, "M3 live checks (#271)", gives the results.

The version 2.1.341 is in `testedVersions` of the Claude entry of `src-tauri/providers.json` (since issue #274; in `src/drivers/claude/parser.rs` until issue #313). The parser tests replay these files (each line is a known type, each turn ends one time, and the tests of C3 and C4), and the test `the_fixtures_hold_no_personal_data` checks them. The other fixture kinds (the turn control, the bus and the context of #3 to #6) are recorded on 2.1.335 only.

## Changes to the copies

- The test filtered and scrubbed each copy (`live_m3_checks.rs`, `live_common/record.rs`). The temporary folder of the run is `/TMP/aichatrooms-live-m3-7zBdbI`, and the home directory is `/HOME`.
- The values of the setup lists of `system/init` (`slash_commands`, `agents`, `skills`, `plugins`) are `REMOVED`. The `get_context_usage` reply keeps only its key names and the two token counts.
- `stdin.jsonl` holds the lines that the test wrote to stdin.

Before you add or change a file here, read it. The repository is public.

## Contents

| Path | Check | What it holds |
| --- | --- | --- |
| `permissions/accept-edits-commit/` | C3, C5, C6 | `acceptEdits` in a git worktree: the bus call and a `Write` with no request, then `can_use_tool` for `git commit`, `system/vcs_state_changed`, and the `get_context_usage` reply. |
| `permissions/interrupt-and-deny-stop/` | C4 | `default`: two `can_use_tool` requests open at the same time, an `interrupt` while a request waits (`control_cancel_request`), and a deny with `interrupt: true`. |
| `m3-live/handoff-interrupt-edit/` | #285 | Recorded by the M3 live test (`live_m3.rs`) on 12 December 2026, with `--include-partial-messages`: the handoff first turn of a new session, a delivery turn with a bus `send`, an `interrupt` 25 ms after the start of a turn (`error_during_execution`/`aborted_streaming`), then `set_model`, `apply_flag_settings`, `get_settings` (only its key names and `applied.model` and `applied.effort` stay) and `set_permission_mode` with no turn, and a turn on the new model. New kinds: `stream_event/*`, `system/status` (`requesting`), `system/thinking_tokens`, `rate_limit_event` with `allowed_warning`. |
| `api-key-refused/` | #371 | **Recorded live, cut** (the L5 run of 15 December 2026, a valid Anthropic API key on an account with no credit): `lines.jsonl` holds the assistant line with `error: "billing_error"` (HTTP 400) and the `result` "Credit balance is too low" (`terminal_reason: "api_error"`), copied from the scrubbed record of the run. Each session, message, request and user message ID is zeroed, and the times are fixed. The test `a_credit_refusal_on_the_key_route_is_a_refusal_of_the_key` (`src/drivers/claude/parser.rs`) replays it. The file is not `stdout.jsonl`, so the replay tests skip it. It is the only live recording of this case. |
| `api-key-turn/` | #325 | **Recorded live, cut** (the third L5 run of 15 December 2026, a valid Anthropic API key on an account with credit, `CLAUDE_CONFIG_DIR` in a throwaway folder): `lines.jsonl` holds the lines of one paid turn on the API-key route, from `system/init` (signal 2: `apiKeySource: "ANTHROPIC_API_KEY"`, `served_by_anthropic: true`) to the `result` (`subtype: "success"`, `terminal_reason: "completed"`, `total_cost_usd`, `modelUsage` with `provider: "firstParty"` and `costBasis: "list"`). The turn has no `rate_limit_event`. Each session, message, request and user message ID is zeroed, the times are fixed, the setup lists of `system/init` are `REMOVED`, and the random parts of the temporary folders are `XXXXXX`. The test `a_paid_turn_on_the_key_route_has_the_signal_of_the_key` (`src/drivers/claude/parser.rs`) replays it. The file is not `stdout.jsonl`, so the replay tests skip it. |
| `m3-live/compact-keep/` | #285 | Recorded by the M3 live test on 12 December 2026 (run 3): one `/compact` step with a keep text in the process of an adopted session. `system/status` `compacting` and `compact_result: "success"`, `system/init`, `system/compact_boundary` (`pre_tokens`, `post_tokens`), the summary (`REMOVED`), the `Compacted` replay, and a `result` with `local_command: "compact"` and no `terminal_reason`. Only the lines of the step; `meta.json` lists the edits of the copy step. |

Each directory holds `stdout.jsonl`, `stdin.jsonl` and `meta.json` (the arguments, the counts of lines, and the changes).
