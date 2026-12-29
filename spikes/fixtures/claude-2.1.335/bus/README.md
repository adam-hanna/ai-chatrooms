# Fixtures of spike #4: bus attach

These files are the output of real runs of Claude Code 2.1.335 on a subscription login, recorded on 3 Dec 2026 with `spike-claude-4` (issue #4). The results are in `docs/drivers.md`, "Bus attach, MCP isolation and protocol card (#4)".

Each `stdout.jsonl` holds the stdout lines of one process, byte for byte as the CLI printed them, with the replacements below. The key order is the order of the CLI. `stdin.txt` is the prompt. `meta.json` holds the arguments.

| Directory | What it holds |
| --- | --- |
| `mcp-echo/` | One turn. The agent calls `ToolSearch`, then `mcp__room__echo`. The call runs because of `--allowedTools mcp__room__echo`. |
| `mcp-denied/` | The same turn with no permission rule, in the `default` permission mode. The stream has `system/permission_denied`, a `tool_result` with `is_error: true`, and `permission_denials` in the `result` event. |
| `mcp-echo-tool-search-off/` | The same turn as `mcp-echo/`, with `ENABLE_TOOL_SEARCH=false` in the environment of the child. The agent calls `mcp__room__echo` directly. |
| `control-mcp-status/` | `requests.jsonl`: the two control requests that the spike sends. `responses.jsonl`: three replies to `mcp_status`, from three processes: a connected server, a URL with an unknown token (HTTP 404), and a URL with a closed port. |

## Replacements

- The home directory is `/Users/USER`.
- The working directory of each turn is `/private/tmp/agentrooms-spike4`. The transcript directory name in `memory_paths` uses the same replacement.
- The token in each bus URL is `TOKEN`. The tokens were random and were valid only for one run of the test MCP server.
- `credential_expires_at` on each `result` event is a fixed time.
- The path of the `--mcp-config` file in `meta.json` is `<private dir>/mcp.json`.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` keeps its value. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.

The files contained no e-mail address, account ID, organization ID or host name. The IDs that remain (`session_id`, `uuid`, message ID, request ID, tool-use ID) name throwaway sessions.

To make these files again, take the `out` lines of a log (`jq -r 'select(.dir=="out")|.line' logs/claude4-<name>-<time>.jsonl`) and make the same replacements before you commit.
