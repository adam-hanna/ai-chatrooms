# Codex 0.158.0 fixtures

Spike #8 recorded these files on 3 December 2026 from the harness logs of real runs on the subscription login. No API-key variable was in the environment of the child process.

The files are scrubbed. The home directory is `/Users/USER`. The email, the account ID, the installation ID, the host name, the rate-limit credit IDs, and the `cf-ray` and request IDs are replaced. `planType` and `plan_type` are `"PLAN"` (#479). The event structure is unchanged.

The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId`, `rateLimitResetCredits` and `rate_limits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, and the overage texts are `<overage>`. `status` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.

Each directory holds:

- `stdout.jsonl`: the stdout lines of the CLI, in order.
- `stdin.txt`: the lines that the spike wrote to stdin. For `app-server`, each line is one JSON-RPC message. For `exec`, it is the prompt.
- `stderr.txt`: the stderr lines.
- `meta.json`: the arguments, the names of the removed variables, and the kill and exit events.

| Directory | Route | Content |
| --- | --- | --- |
| `app-server/` | `codex app-server` | Handshake, `account/rateLimits/read`, `account/read`, `thread/start`, two turns with text deltas. The spike then killed the process. |
| `app-server-resume/` | `codex app-server` | `thread/resume` of a thread whose last turn was killed (`status: "interrupted"`), then one turn. |
| `app-server-tool/` | `codex app-server` | One turn with a `commandExecution` item. `approvalPolicy` is `never`. |
| `app-server-logged-out/` | `codex app-server` | An empty `CODEX_HOME` (no login). `account/read` returns `account: null`. The turn fails with HTTP 401. |
| `exec/` | `codex exec --json` | A new thread, one turn. |
| `exec-resume/` | `codex exec resume <id> --json` | One more turn on the thread of `exec/`. |
| `exec-resume-other-model/` | `codex exec resume <id> --json` | A resume with no `-m`. The stream has an item of type `error` that warns about the model change. The turn completes. |
| `exec-tool/` | `codex exec --json` | One turn with a `command_execution` item. |
| `app-server-compact/` | `codex app-server` | Spike #11. Three turns (one with a long tool output), `thread/compact/start` with its `contextCompaction` item, `thread/read`, then one turn. Each model request has a `thread/tokenUsage/updated` notification. |
| `app-server-compact-resume/` | `codex app-server` | Spike #11. `thread/resume` of the compacted thread on a new process. The history has a turn with one `contextCompaction` item. |
| `app-server-auto-compact/` | `codex app-server` | Spike #11. `config.model_auto_compact_token_limit` is 20000. Codex starts a compaction in the middle of turn 2. |
| `exec-auto-compact/` | `codex exec resume <id> --json` | Spike #11. Codex compacts in the middle of the turn, and the stream has no event for it. `rollout-excerpt.jsonl` holds the `token_count` lines and the `compacted` line of the rollout file of this thread. |
| `app-server-interrupt/` | `codex app-server` | Spike #10. `turn/interrupt` while the agent runs `sleep 60`: `turn/completed` with `status: "interrupted"`. Then a plain turn, two `turn/interrupt` requests with no active turn (errors), the late `item/completed` of the command, and `thread/read`. |
| `app-server-steer/` | `codex app-server` | Spike #10. Three turns: `turn/steer` while a command runs (with one refused steer before it), `turn/steer` in a text reply, and a second `turn/start` while a turn runs. Then a `turn/steer` with no active turn (error). |
| `app-server-model-effort/` | `codex app-server` | Spike #10. `model` on `thread/start`. Turns with `effort: "low"`, `effort: "max"` (a `reasoning` item), a new `model` on `turn/start`, a bad effort and a bad model (two turns with `status: "failed"`). |
| `app-server-model-list/` | `codex app-server` | Spike #10. `model/list` with `{}`, with `includeHidden: true`, and with `limit: 1` and a cursor. No turn. |
| `exec-sigint/` | `codex exec --json` | Spike #10. The agent runs `sleep 59`. The spike sent SIGINT to the process. The stream ends with no `turn.completed`. The exit code is 1. |

Spike #11 scrubbed its files in the same way. It also replaced the temporary directory with `/tmp`, the response IDs, and `plan_type`. In `rollout-excerpt.jsonl` the `compacted` line is reduced: each item of `replacement_history` has only `type` and `role`, and the IDs are replaced. The `token_count` lines are complete.

The directories of spike #10 are scrubbed in the same way. In them, the working directory of a thread is `/tmp/SPIKE/<name>`, and `meta.json` lists all variables that the harness removed at that time.
