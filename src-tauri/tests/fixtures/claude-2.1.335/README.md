# Claude Code 2.1.335: parser fixtures

These files are copies of the recorded runs in `spikes/fixtures/claude-2.1.335/` (spikes #3, #4, #5 and #6, recorded on 3 Dec 2026 on a subscription login). The tests of `src-tauri/src/drivers/claude/parser.rs` replay them. The app does not read `spikes/`, because `spikes/` is throwaway.

`docs/drivers.md` explains each run. The README files in the source directories tell what each run did and which values the spikes replaced.

## Changes to the copies

- The home directory is `<home>`. The source files have the home directory of a placeholder user `USER`.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId` and `rateLimitResetCredits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, the overage texts are `<overage>`, and `planType` is `PLAN`. `status`, `errorCode` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file below `tests/fixtures/`. The source files in `spikes/` keep the recorded values.
- Nothing else is changed. Each other part of a line has the bytes of the source file.

Before you add or change a file here, read it. The repository is public. A file must hold no e-mail address, no account or organization ID, no home directory, no host name, no token and no plan name. The test `the_fixtures_hold_no_personal_data` searches each file for an e-mail address and for a home directory.

## Contents

| Path | Source | What it holds |
| --- | --- | --- |
| `stdout.jsonl`, `meta.json`, `stderr.txt` | #3 | One normal turn with `--include-partial-messages`. The prompt was "Reply with the word ok." |
| `bus/mcp-echo/` | #4 | One turn: `ToolSearch`, then `mcp__room__echo`. No partial messages. |
| `bus/mcp-denied/` | #4 | The same turn with no permission rule. The tool result has `is_error: true`. |
| `bus/control-mcp-status/` | #4 | Three `mcp_status` replies: connected, unknown token, closed port. |
| `turn-control/initialize/` | #5 | The `initialize` and `get_settings` replies. The `account` values are placeholders. |
| `turn-control/interrupt-control-request/` | #5 | An interrupt while an MCP tool runs, then one more turn. |
| `turn-control/interrupt-control-request-text-bash/` | #5 | Interrupts in streamed text and in a Bash command, then one more turn. |
| `turn-control/interrupt-sigint/` | #5 | SIGINT while an MCP tool runs. |
| `turn-control/interrupt-queued/` | #5 | Interrupts while a second user message waits (`cancel_queued`, `send_now`). |
| `turn-control/steer-tool/` | #5 | A second user message while a tool runs. One turn answers both. |
| `turn-control/steer-text/` | #5 | A second user message while text streams. It runs as the next turn. |
| `turn-control/steer-priority-now/` | #5 | A second user message with `"priority":"now"`. It stops the turn. |
| `turn-control/cli-turn/` | #195 | A turn that starts a background `sleep 8`, then the turn that the CLI starts by itself when the task ends. Recorded on 8 Dec 2026 through the Claude driver. `meta.json` lists the changes to the recording. |
| `turn-control/prompt-race/` | #201 | A turn that starts a background `sleep 6`. When the task ends, the driver writes a second message: the CLI first runs a turn by itself, then the turn of the message. Recorded on 9 Dec 2026 through the Claude driver. `meta.json` lists the changes to the recording. |
| `context/auto-long-lived/` | #6 | Two failed automatic compactions, then one good automatic compaction. |
| `context/manual-long-lived/` | #6 | Two turns, `/compact <keep>`, one more turn. |

The files in each directory: `stdout.jsonl` (the stdout lines of the CLI), `stdin.jsonl` or `stdin.txt` (the lines that the spike wrote), `timeline.jsonl` (the order of the stdin and stdout lines, where the spike recorded it), `meta.json` (the arguments and the exit status).
