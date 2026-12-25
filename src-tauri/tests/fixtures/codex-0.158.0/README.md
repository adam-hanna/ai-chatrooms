# Codex 0.158.0 fixtures

These files are copies of the recordings in `spikes/fixtures/codex-0.158.0/`. Spikes #8, #9, #10 and #11 recorded them on 3 December 2026 with codex-cli 0.158.0 (`codex app-server`) on the subscription login. `spikes/fixtures/codex-0.158.0/README.md` and `SPIKE-9.md` tell what each run did. The tests of `src/drivers/codex/parser.rs` and `src/drivers/codex/protocol.rs` replay them. `spikes/` is throwaway, so the app does not read it.

Each directory holds:

- `stdout.jsonl`: the stdout lines of `codex app-server`, in order.
- `stdin.txt`: the JSON-RPC lines that the spike wrote to stdin.
- `meta.json`: the arguments, the names of the removed variables, and the process events.

The spikes scrubbed the files. The copy step scrubbed them again: `planType` is `"PLAN"`, the e-mail is `EMAIL`, the home directory is `/HOME`, and the host name is `HOST`. The event structure is unchanged. A test (`the_fixtures_hold_no_personal_data`) checks each file.

The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId` and `rateLimitResetCredits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, the overage texts are `<overage>`, and `planType` is `PLAN`. `status`, `errorCode` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file below `tests/fixtures/`. The source files in `spikes/` keep the recorded values.

| Directory | What the tests use it for |
| --- | --- |
| `app-server/` | Two plain turns: text deltas, usage, completion. `account/read` with a login. |
| `app-server-tool/` | A `commandExecution` item. |
| `app-server-mcp-approval/` | An `mcpToolCall` item and a server request (`mcpServer/elicitation/request`). |
| `app-server-mcp-denied/` | An `mcpToolCall` item that failed. |
| `app-server-interrupt/` | An interrupted turn, and the `item/completed` of its command after a later turn. |
| `app-server-auto-compact/` | A compaction that Codex started in the middle of a turn. |
| `app-server-compact/` | A compaction turn of `thread/compact/start`. |
| `app-server-logged-out/` | `account/read` with no login, and a turn that fails with HTTP 401. |
| `app-server-model-list/` | `model/list`. |
| `app-server-resume/` | `thread/resume`, and the usage notification directly after it. |
| `app-server-steer/` | `turn/steer`, and a second `turn/start` that steers the active turn. |
| `app-server-reasoning/` | `reasoning` items (`item/started`, `item/completed`) and a bus `send` in a delivery turn. Recorded by the M2 live test (#230) on 10 December 2026; `meta.json` tells what changed. |
| `app-server-m3-ask/` | The Ask preset (`on-request` + `read-only`): `item/fileChange/requestApproval` with the `item/started` and `item/completed` of its `fileChange`, `item/commandExecution/requestApproval` with a `reason`, `thread/list`, `thread/read`, and two `thread/start` probes with no turn. Recorded by the M3 live checks (#271) on 11 December 2026. |
| `app-server-m3-cancel/` | A turn that fails with HTTP 429 (`error` with `responseTooManyFailedAttempts`, `willRetry: false`), then the decision `cancel` on `item/commandExecution/requestApproval` (#271). |

A person records fixtures. CI never does. To test a new CLI version, record its runs, scrub them, put them in `codex-<version>/`, and add the version to `testedVersions` of the Codex entry in `src-tauri/providers.json`.
