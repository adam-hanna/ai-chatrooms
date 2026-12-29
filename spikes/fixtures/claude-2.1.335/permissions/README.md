# Permission fixtures (issue #7)

Each directory is one run of `spike-claude-7` with Claude Code 2.1.335 on a subscription login, recorded on 3 Dec 2026. `docs/drivers.md`, "Permissions (#7)", gives the results.

Files in each directory:

- `stdout.jsonl`: the stdout lines of the CLI, in order. A run with more than one process has the lines of all processes, one after the other. Each process starts with a `system/init` line.
- `stdin.jsonl`: the lines that the spike wrote to the CLI: text prompts, user messages, control responses and control requests.
- `requests.jsonl`: one line for each permission request: `{"source": "mcp" | "control", "request": ..., "answer": "<the answer JSON as text>", "delay_s": n}`. For the source `mcp`, `request` is the `arguments` object of the MCP `tools/call`.
- `argv.json`: the argument list of each CLI process.

| Directory | What it shows |
| --- | --- |
| `mcp-allow` | Mode `default`, MCP tool route, one process. Three requests (`Write`, `Bash`, `Write` outside the working directory), each allowed. |
| `mcp-deny` | MCP tool route. One request, denied with a reason. The reason is the content of the `tool_result`. `permission_denials` in the `result`. |
| `mcp-accept-edits` | `--permission-mode acceptEdits`. Six actions, three requests. |
| `no-route-denied` | No `--permission-prompt-tool`. Three `system/permission_denied` events. |
| `dont-ask` | `--permission-mode dontAsk --allowedTools mcp__room-test__echo`. One MCP tool runs, one MCP tool and one `Bash` call are denied by the mode. |
| `control-long-lived` | `--permission-prompt-tool stdio`, one long-lived process, four turns: allow, deny with a reason, allow with `updatedPermissions`, and a turn where the new rule applies. |
| `control-deny-interrupt` | Control route, one process per turn with stdin open. Turn 1: allow with a changed `updatedInput`. Turn 2 (`--resume`): deny with `interrupt: true`, `result` with `terminal_reason: "aborted_tools"`. |
| `control-set-mode` | Long-lived process. `set_permission_mode` to `acceptEdits` before turn 2 and to `bypassPermissions` before turn 3, with the `control_response` and `system/status` lines. |
| `control-wait-330` | Control route. The answer came 330 s after the request. |
| `mcp-http-timeout` | MCP tool on Streamable HTTP with a silent JSON answer and default settings. The tool call fails after 60 s with `The operation timed out.` |
| `mcp-sse-progress-wait-330` | MCP tool on Streamable HTTP with an SSE answer and a progress notification each 30 s. The answer came 330 s after the request. |

## Scrub note

`scrub.py` in this directory made the files from the raw logs in `spikes/logs/`. It replaces text and does not parse the stdout lines, so each line is as the CLI printed it, apart from these replacements:

- The home directory is `/Users/USER`.
- The temporary directory of the user (`/private/var/folders/<x>/<y>/T/`) is `/private/tmp/`. The transcript directory name in `memory_paths` uses the same replacement.
- `credential_expires_at` on the `result` event is a fixed time.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId`, `rateLimitResetCredits` and `rate_limits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file. A later edit made this change, not `scrub.py`.

The script stops if a file still holds the user name, the host name, the home directory or an e-mail address. The files were also read by hand. They contained no account ID and no organization ID. The IDs that remain (`session_id`, `uuid`, message ID, request ID, tool use ID) name throwaway sessions. The lists `skills`, `slash_commands`, `agents` and `plugins` in `system/init` are as the CLI printed them, as in the fixture of issue #3.
