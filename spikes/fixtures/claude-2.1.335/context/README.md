# Claude Code 2.1.335: context fixtures

Spike #6 recorded these files on 3 December 2026 from the harness logs of real runs on the subscription login. No API-key variable was in the environment of the child process. `docs/drivers.md`, "Context: compaction and context usage (#6)", has the results.

The files are scrubbed. The event structure is unchanged, and each stdout line has the key order and the spacing that the CLI wrote.

- The home directory is `/Users/USER`.
- The working directory is `/private/tmp/agentrooms-spike6`. The transcript directory name uses the same replacement.
- `credential_expires_at` on each `result` event is a fixed time.
- The process ID in `messaging_socket_path` is `0`.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId`, `rateLimitResetCredits` and `rate_limits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.

The files contained no e-mail address, account ID, organization ID or host name. The IDs that remain (`session_id`, `uuid`, message IDs) name throwaway sessions.

Each directory holds:

- `stdout.jsonl`: the stdout lines of the CLI, in order.
- `stdin.txt`: the lines that the spike wrote to stdin. For a long-lived process, each line is one JSON message. For a process per turn, it is the prompt.
- `stderr.txt`: the stderr lines. Each one is empty.
- `meta.json`: the arguments, the names of the removed variables, and the exit event. The variables that the spike added are in `note`.

| Directory | Process model | Content |
| --- | --- | --- |
| `manual-long-lived/` | Long-lived | Two turns, `get_context_usage`, `/compact <what to keep>`, `get_context_usage`, one turn, `get_context_usage`. |
| `manual-per-turn/` | Process per turn | The `/compact <what to keep>` step only, with `--resume`. |
| `auto-long-lived/` | Long-lived | `--autocompact 100k` and `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=5`. Turns 1 and 2 have a failed automatic compaction (`too_few_groups`). Turn 3 has a good automatic compaction (`trigger: "auto"`). |
| `auto-per-turn/` | Process per turn | The same settings. One turn with a good automatic compaction. |
| `context-command-per-turn/` | Process per turn | The prompt `/context`. The `assistant` event has `context_usage`. |
| `compact-no-messages/` | Long-lived | `/compact` on a new session. The command fails, and the `result` is good. |
| `compact-disabled/` | Process per turn | `/compact` with `DISABLE_COMPACT=1`. |

The tests in `spikes/claude/src/bin/spike-claude-6/parse.rs` replay these files.
