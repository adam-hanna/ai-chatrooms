# Codex 0.177.4 fixtures

The M3 live test (issue #285, `src-tauri/tests/live_m3.rs`) recorded this run on 12 December 2026 with codex-cli 0.177.4 (`codex app-server`) on a subscription login, with the model `gpt-5.6-luna` and the effort `low`. `docs/drivers.md`, "The M3 live test (#285)", gives the results.

The version 0.177.4 is in `testedVersions` of the Codex entry of `src-tauri/providers.json`. The parser tests replay this run (each turn ends one time, no parse error), and the test `the_fixtures_hold_no_personal_data` checks it. The other fixture kinds are recorded on 0.158.0 only.

Codex 0.177 starts a managed background service with its TUI. The service can hold a thread of the user after the TUI exits, and then `thread/resume` of that thread fails (#308). The run `app-server-m3-live/` has no adopted thread.

## Changes to the copies

- The test filtered and scrubbed each copy (`live_m3.rs`, `live_common/filter.rs`, `live_common/record.rs`). The temporary folders are `/TMP/...`, the home directory is `/HOME`, the host name is `HOST`, and `planType` is `PLAN`.
- The `config/read` reply is `REMOVED`. `account` and `userId` of `account/read` are `REMOVED`. `installationId` and `chatgptAccountId` are all zeros.
- `stdin.txt` holds the lines that the driver wrote to stdin.
- The rate limit state of the account is neutral (#479): each value of `rate_limit_info`, `rateLimits`, `rateLimitsByLimitId` and `rateLimitResetCredits` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). Numbers are 0, `true` is `false`, lists are empty, `rateLimitType` and the keys of `unifiedWindows` are `<window>`, the overage texts are `<overage>`, and `planType` is `PLAN`. `status`, `errorCode` and the names of the vendor keep their values. The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file below `tests/fixtures/`.

Before you add or change a file here, read it. The repository is public.

## Contents

| Directory | What the tests use it for |
| --- | --- |
| `app-server-active-writer/` | **Written by hand, not recorded** (#308): the error -32600 "thread <id> already has an active writer" of `thread/resume`, from the error text of run 1 of the M3 live test of 12 December 2026. The thread ID is all zeros. The request has only `threadId`. |
| `api-key-refused/` | **Recorded live, cut** (issues #325 and #371, the L5 run of 15 December 2026, a valid OpenAI API key on an account with no credit): `lines.jsonl` holds the `error` notification and the `turn/completed` of the failed turn, copied from the scrubbed record of the run. Each thread, turn and session ID is all zeros, and `emittedAtMs`, `startedAt` and `completedAt` are 0. The test `a_quota_refusal_on_the_key_route_is_a_refusal_of_the_key` (`src/drivers/codex/parser.rs`) replays it. The folder has no `stdout.jsonl`, so the replay tests skip it. It is the only live recording of this case. |
| `login-status/` | **Written by hand, not recorded** (issue #325, the L5 run of 15 December 2026): `cases.json` holds the exit code and the stderr of `codex login status` in each state, from the vendor source (`codex-rs/cli/src/login.rs`, `run_login_status`, at the tag `rust-v0.177.4`), with the state that the app reads. The masked key is obviously fake. The test `login_state_reads_each_output_of_0_177_4` (`src/drivers/codex/factory.rs`) reads it. The folder has no `stdout.jsonl`, so the replay tests skip it. |
| `app-server-plan/` | **Recorded live, cut** (issue #466 (b), the second run of `live_history_gaps.rs` of 24 December 2026, with `tools.update_plan.enabled`): `lines.jsonl` holds the lines of one turn, from the `turn/start` reply to `turn/completed`, with one `turn/plan/updated` of three steps and no item for the `update_plan` call. Each ID is a zero ID with a counter, and each time is 0. `meta.json` lists the changes of the copy. The test `the_recorded_plan_update_gives_one_plan_event` (`src/drivers/codex/parser.rs`) replays it. The folder has no `stdout.jsonl` (the copy has no stdin), so the replay tests skip it. |
| `app-server-m3-live/` | Edit in worktree (`on-request` + `workspaceWrite`) in a git worktree: a `fileChange` with no request and `turn/diff/updated`, a `git commit` with `item/commandExecution/requestApproval` (`proposedExecpolicyAmendment`, `availableDecisions`) and `accept`, a bus `send`, a `turn/interrupt` after the first tool call (`status: "interrupted"`), and a turn with the edited effort and preset. New kinds: `skills/changed`, `turn/diff/updated`, `remoteControl/status/changed`, `account/updated`. |
| `app-server-m4-live/` | Recorded by the M4 live test (`live_m4.rs`, issue #332) on 15 December 2026, on Full auto (`never` + `dangerFullAccess`): the first turn, then a turn with `sleep 20` and the urgent message of the app as `turn/steer` with `clientUserMessageId` 5 s after `turn/started`. The `userMessage` item of the steer has that ID as `clientId` and comes while the command runs; one `turn/completed`. No new kind: the kinds of design-m4 13.3 (`deprecationNotice`, `warning`, `thread/goal/cleared`, `contextCompaction` items) did not come in this thread. |

Each directory holds `stdout.jsonl`, `stdin.txt` and `meta.json` (the arguments, the counts of lines, and the changes).
