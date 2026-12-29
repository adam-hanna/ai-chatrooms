# Fake `claude` for the driver tests

`claude` in this directory is a POSIX shell script. The tests of `tests/claude_driver.rs` and `tests/m1_claude_e2e.rs` start it in place of the real Claude Code CLI. No test starts the real CLI.

## What it checks

At each start in the stream mode, the script checks its own arguments and environment. A failed check prints `FAKE CLAUDE: <reason>` on stderr, writes `FAIL <reason>` to the record file, and exits with code 97. It fails when:

- `--bare` is an argument, or the instruction text is an argument (`--append-system-prompt`).
- `-p`, `--strict-mcp-config`, `--verbose`, `--input-format stream-json` or `--output-format stream-json` is missing.
- The permission mode is `plan`.
- `ENABLE_TOOL_SEARCH` is not `false`.
- A session process (`--session-id` or `--resume`) has no `--include-partial-messages`, no `--mcp-config`, no `--append-system-prompt-file`, no `--system-prompt-snapshot off`, a mode that is not the mode of a preset (`default`, `acceptEdits`, `bypassPermissions`), no `--permission-prompt-tool stdio`, or `--allowedTools` other than `mcp__room`.
- An answer to a permission request holds `updatedPermissions`, or answers a request that does not wait.
- No flag follows the value of `--mcp-config` or `--allowedTools` (both are variadic).
- The MCP configuration file or the instruction file does not have the mode `-rw-------`, or its directory does not have the mode `drwx------`.
- The member token of the bus URL (read from the MCP configuration file) is in an argument or in the environment.

## Variables

| Variable | Use |
| --- | --- |
| `FAKE_CLAUDE_SCENARIO` | The behaviour. Default `normal`. |
| `FAKE_CLAUDE_SCENARIOS` | A file with one scenario on each line. Each start of a stream process takes the first line and removes it, so each start of one member can do something else. With no file, or with no line left, `FAKE_CLAUDE_SCENARIO` applies. The record gets `SCENARIO <name>` for each line taken. Processes can start at the same time: a lock directory (`<file>.lock`, made with `mkdir`) makes the read and the rewrite one step, so each line goes to exactly one start. |
| `FAKE_CLAUDE_RECORD` | A file. The script adds `ARGS <arguments>`, `MCP <file content>`, `IN <stdin line>` for each stdin line, `FAIL <reason>` and `EOF`. |
| `FAKE_CLAUDE_AUTH_JSON` | The stdout of `claude auth status --json`. |
| `FAKE_CLAUDE_AUTH_CODE` | The exit code of `claude auth status --json`. |

## Replies

The script replays the recorded lines of `tests/fixtures/claude-2.1.335/`, with the session ID and the request IDs of the driver:

- `initialize`: line 1 of `turn-control/initialize/stdout.jsonl`. The `account` object has the placeholder e-mail address `fake.user@example.com`, or the `account` of a route scenario. The route values are the recorded values of `docs/drivers.md`, "Claude Code: the signals".
- `mcp_status`: a line of `bus/control-mcp-status/responses.jsonl`, with the bus URL of the MCP configuration file in `config.url` (the real CLI puts the URL with the token there).
- A user message: `stdout.jsonl` (one turn with partial messages), or `bus/mcp-echo/stdout.jsonl` for the scenario `tool`. The recording of `stdout.jsonl` ran with no MCP server, so its `system/init` has `"mcp_servers":[]`. The script puts the bus (`room`, `connected`) in it, as the real CLI with `--mcp-config` does (`bus/mcp-echo`).
- A user message with a `uuid` (each message of the driver): first `command_lifecycle` `queued` and `started` with that `uuid`, as the real CLI sends them (issue #201), then the lines of the scenario. The scenarios `cli_turn`, `prompt_race`, `prompt_race_exit` and `prompt_joined` replay the recorded lifecycle lines, with the `uuid` of the message in place of the recorded one.
- M3 (#274): `get_context_usage` (`maxTokens` 400000 and `totalTokens` 4242, with a setup list that the driver must not keep), `set_model` (an error for `no-such-model`), `apply_flag_settings`, `get_settings` (with a settings value that the driver must not log), `set_permission_mode` (the reply and a `system/status` line), and `interrupt`. A user message `/compact ...` replays lines 9 to 15 of `context/manual-long-lived/stdout.jsonl` (the `/compact` step of #6).
- End of stdin: exit with code 0.

The lines of the scenarios `login_turn`, `failed_turn`, `unknown_session` and `control_error` are not recorded. The script builds them from the shapes that `docs/drivers.md` gives ("Results that are not a good turn", "Claude Code: no credential", "Control requests on stdin").

## Scenarios

| Scenario | Behaviour |
| --- | --- |
| `normal` | The recorded replies. |
| `tool` | A turn with a `ToolSearch` call and a bus tool call. |
| `slow_init` | The `initialize` reply comes after 0.2 s. |
| `silent_init`, `silent_mcp` | No reply to `initialize` or to `mcp_status`. |
| `control_error` | An error reply to `initialize`. Its text holds the bus URL. |
| `route_api_key`, `route_bedrock`, `no_credential` | Another `account` in the `initialize` reply. |
| `route_api_key_credit` | The `account` of `route_api_key`. A turn: the `system/init` with `apiKeySource: "ANTHROPIC_API_KEY"`, then the lines of `claude-2.1.341/api-key-refused/lines.jsonl` (an account with no credit, #371). |
| `bad_models` | The first model row of the `initialize` reply has no `value`, so the driver cannot read the model list (M4: the fallback list of the catalog). |
| `bus_failed` | The bus server is `failed` (unknown token). |
| `bus_pending`, `bus_pending_forever` | The bus server is `pending` for two replies, or for each reply. |
| `isolation` | A second MCP server is in the `mcp_status` reply. |
| `exit_on_start`, `exit_on_init`, `login_on_init` | The process exits at its start or at `initialize`, with a stderr line. |
| `old_cli`, `old_value` | #490: with `--thinking-display`: the error of the option parser (an unknown option, or a value that is not allowed) on stderr, and exit code 1. With no such option: `normal`. |
| `unknown_session`, `unknown_session_late` | With `--resume`: the reply of an unknown session ID, at the start or at `initialize`. |
| `hang_turn`, `ignore_term` | A turn that starts and never ends. `ignore_term` also ignores `SIGTERM`. |
| `silent_turn` | A turn that prints no line at all. |
| `lost_result_cut` | A turn whose `result` line is cut to 40 bytes, so it is not JSON. |
| `lost_second_result` | The first turn of the process is normal. Each later turn is a `lost_result_cut` turn. |
| `oversize_event_then_slow_result` | A turn with an `assistant` line of more than 32 MiB after its other lines, 1 s of silence, then the `result`. The turn must complete. |
| `oversize_result` | A turn whose `result` line has more than 32 MiB: the recorded `result` line of `bus/mcp-echo` with a long `result` text, in the field order of the CLI (`type` after the text). Its start tells that the turn completed. |
| `init_other_session`, `init_other_server` | The `system/init` of the turn has another session ID, or a second MCP server. |
| `init_no_bus` | The `system/init` of the turn lists no MCP server. |
| `init_unreadable_server` | The `system/init` of the turn lists the bus and a second entry with no `status`. |
| `init_unreadable` | The `system/init` of the turn has a session ID of 300 bytes, which the parser refuses. |
| `init_unreadable_hold` | `init_unreadable`, and the script ignores `SIGTERM`, so that the process lives until the stop procedure kills it. |
| `close_stdin` | The script closes its stdin before the `mcp_status` reply, waits 1 s, and exits with code 0. The next write of the driver finds a broken pipe. |
| `close_stdin_after_turn` | The script runs the turn of the first user message, then closes its stdin, waits 1 s, and exits with code 0. The next prompt of the driver finds a broken pipe. |
| `orphan_stdout` | In a turn, the script starts a `perl` process in the background in a process group of its own (`setpgrp`), so that it keeps a copy of stdout and stderr also when the group of the CLI is killed. The orphan writes `ORPHAN <pid>` to the record, with its pid as the system knows it (on Windows the pid of Windows from `/proc/$$/winpid`, issue #456), and sleeps 3 s. The script waits until that line is in the record, then exits with code 1. |
| `stray_then_slow_result` | A line that is not JSON early in the turn, the rest of the turn, 1 s of silence, then the `result`. The turn must complete. |
| `many_deltas_exit` | The turn of `many_deltas` with its `result`, then an exit with code 0 at once. |
| `stderr_long_line` | One stderr line of 100 000 bytes at the start. |
| `exit_mid_turn` | The process exits with code 1 in a turn. |
| `lost_result` | A turn with no `result` line, and no other lost line. |
| `failed_turn`, `login_turn` | A turn that fails, or that fails with "Not logged in". |
| `malformed` | A line that is not JSON and a line of more than 32 MiB before the turn. |
| `route_change` | The `system/init` of the turn shows an API key. |
| `many_deltas` | A turn with 600 text deltas. |
| `cli_turn` | The recording `turn-control/cli-turn` (issue #195). Each user message gets its prompted turn, which starts a background task. After the second user message (the first delivery), the script waits 0.2 s and prints the turn that the CLI starts by itself when the task ends. |
| `prompt_race` | The recording `turn-control/prompt-race` (issue #201). The first user message gets the first turn of the recording (lines 1 to 30). Each later message gets the race (lines 31 to 59): the end of the background task, `queued` of the message, a turn that the CLI starts by itself, then `started` and the turn of the message. |
| `prompt_race_exit` | `prompt_race`, but each later message gets lines 31 to 52 (the turn of the message starts), then the script exits with code 1. |
| `prompt_joined` | `prompt_race`, but the CLI takes each later message into its own turn: lines 31 to 46, `started` of the message, the `result` of the turn of the CLI with the message in `user_message_uuids`, then `completed`. This order is not recorded (`docs/drivers.md`, "Steer"). |
| `stderr_noise` | 3000 stderr lines that hold the bus URL, before the replies. |
| `permission` | M3. Each user message gets a turn that asks for `Bash` `touch p.txt` with a `can_use_tool` request (`req-p1`) and waits. An `allow` answer completes the turn, a deny gives the reason to the tool result and completes the turn, and a deny with `interrupt: true` ends it with `aborted_streaming`. An `interrupt` while the request waits gives `control_cancel_request`, the reply, and an `aborted_streaming` result, as in C4 of #271. The record gets `ANSWER allow`, `ANSWER deny` or `ANSWER deny-stop`. |
| `compact_noop` | M3. A `/compact` message gets the "does nothing" lines of `docs/drivers.md` (no `compact_result`, no boundary). |
| `context_silent` | #458. `get_context_usage` gets no reply. |
| `effort_ignored` | M3. `apply_flag_settings` answers `success` and changes nothing, as the CLI does for a bad value (#5). |

## `help-2.1.335.txt`

This file is the output of `claude --help` of Claude Code 2.1.335, recorded on 2026-12-08 for issue #76. The fake prints it for `--help`. The live test `tests/live_claude.rs` reads `--help` of the installed CLI and runs the flag check on it. When the installed CLI has another version, record its help text in a new file with its version in the name.

`--append-system-prompt-file` is not a flag of its own in this text. The text names it only as `--append-system-prompt[-file]` in the text of `--bare`. It is thus in `undeclared_flags` of the descriptor.
