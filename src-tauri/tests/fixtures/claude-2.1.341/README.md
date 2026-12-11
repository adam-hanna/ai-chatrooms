# Claude Code 2.1.341: permission fixtures

The live checks of M3 (issue #271, `src-tauri/tests/live_m3_checks.rs`) recorded these runs on 11 December 2026, on a subscription login, with the model `haiku` and the effort `low`. `docs/drivers.md`, "M3 live checks (#271)", gives the results.

The version 2.1.341 is in `TESTED_VERSIONS` of `src/drivers/claude/parser.rs` since issue #274. The parser tests replay these files (each line is a known type, each turn ends one time, and the tests of C3 and C4), and the test `the_fixtures_hold_no_personal_data` checks them. The other fixture kinds (the turn control, the bus and the context of #3 to #6) are recorded on 2.1.335 only.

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

Each directory holds `stdout.jsonl`, `stdin.jsonl` and `meta.json` (the arguments, the counts of lines, and the changes).
