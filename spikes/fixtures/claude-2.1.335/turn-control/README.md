# Turn control fixtures (#5)

These files are the input and output of real runs of Claude Code 2.1.335 on a subscription login, recorded on 3 Dec 2026 with `spike-claude-5` (issue #5). `docs/drivers.md`, "Turn control (#5)", explains the results.

| Directory | Step | What it shows |
| --- | --- | --- |
| `initialize` | `init` | The `initialize` and `get_settings` control requests and their replies. No turn. |
| `interrupt-control-request` | `interrupt-control --runs 1` | An `interrupt` control request while the MCP tool `slow` runs, then one more turn on the same process. |
| `interrupt-control-request-text-bash` | `interrupt-control --runs 4 --during text,bash` | Interrupts in streamed text (`aborted_streaming`) and in a Bash command (`aborted_tools`), then one more turn. |
| `interrupt-sigint` | `interrupt-sigint --during slow` | SIGINT to a long-lived process in a tool call. The `result` comes, then stdout closes. |
| `interrupt-queued` | `interrupt-queued --cases cancel_queued,send_now` | An interrupt while a second user message waits, with `cancel_queued:true` and with `send_now:true`. |
| `steer-tool` | `steer` | A second user message while a tool runs. The running turn uses it at the next tool boundary. |
| `steer-text` | `steer --during text` | A second user message while text streams. It runs as the next turn. |
| `steer-priority-now` | `steer --priority now` | A second user message with `"priority":"now"`. It stops the turn. |
| `model-effort` | `model-effort` | `set_model`, `apply_flag_settings` and `get_settings`, then `/model` and `/effort` as prompts. |

Files in each directory:

- `stdout.jsonl`: the stdout lines of the CLI, in sequence.
- `stdin.jsonl`: the lines that the spike wrote to stdin, in sequence.
- `timeline.jsonl`: the sequence of the two files. Each line has the time in milliseconds from the process start, the direction (`in` or `out`), and the line number in that file. A parser test needs it to replay an interrupt at the correct moment. In `interrupt-sigint` the signal is not in the timeline: it came between the `tool_use` event and the `tool_result` event.
- `meta.json`: the CLI version, the arguments, the names of the removed variables, and the exit status.

## Scrub note

The lines come from the harness log, which keeps each stdout line as the CLI printed it. The key order is that of the CLI. These replacements were made by a script before the commit:

- The home directory is `/Users/USER`.
- The temporary directory (`/private/var/folders/.../T/`) is `/private/tmp/`. The transcript directory name in `memory_paths` uses the same replacement.
- `credential_expires_at` on each `result` event is a fixed time.
- In the `initialize` reply, the values of `account` are placeholders (`<email>`, `<organization>`, `<subscriptionType>`).
- In each `get_settings` reply, `effective` is `{}` and `sources` is `[]`. The real values are the settings files of the user. These lines were parsed and written again, so their spacing can differ from the CLI output. Their key order is intact.
- The path of the MCP configuration file in `meta.json` has no random part. The file held the token of the test MCP server. The token is not in a fixture.

The IDs that remain (`session_id`, `uuid`, message IDs, tool use IDs, `pid`) name throwaway sessions.

The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId`, `rateLimitResetCredits` and `rate_limits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.
