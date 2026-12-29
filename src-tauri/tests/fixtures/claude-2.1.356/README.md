# Claude Code 2.1.356: the text of a subagent and the thinking summary

**`thinking-summary/` (issue #490)** was recorded on 29 December 2026 with a direct call of the CLI. The test `the_recorded_thinking_gives_the_text_of_its_block_once` (`src/drivers/claude/parser.rs`) replays it. `docs/drivers.md`, "The thinking summary (#490)", gives the results. The rest of this text is about `subagent-text/`.

The second run of the live test of issue #466 (`src-tauri/tests/live_history_gaps.rs`, `gaps_2_claude_subagent`) recorded this turn on 24 December 2026, on a subscription login, with the model `haiku` and the effort `low`, with `--forward-subagent-text`. `docs/drivers.md`, "History gaps (#466)", gives the results.

The version 2.1.356 is not in `testedVersions` of the Claude entry of `src-tauri/providers.json`. Thus the folder has no `stdout.jsonl`, and the replay tests of the tested versions skip it. The test `the_recorded_subagent_text_gives_one_subagent_text_event` (`src/drivers/claude/parser.rs`) replays `subagent-text/lines.jsonl`, and the test `the_fixtures_hold_no_personal_data` checks each file.

The rate limit state of the account is neutral (#479): each value of `rate_limit_info` has the neutral form of `neutral_account_state` (`src-tauri/tests/live_common/record.rs`). The test `m2_0_each_fixture_has_a_neutral_rate_limit_state` (`src-tauri/tests/live_m2.rs`) checks each file.

Before you add or change a file here, read it. The repository is public.

## Contents

| Path | What it holds |
| --- | --- |
| `subagent-text/` | **Recorded live, cut**: one turn on Full auto with a foreground `Agent` call (`run_in_background: false`, `is_backgrounded: false`). With `parent_tool_use_id` set to the ID of the call: one `user` line with the prompt of the subagent as a `text` block, and one `assistant` line with one `text` block. No stream delta has a parent. Then `system/task_updated`, `system/task_notification`, the `tool_result` of the call (the report of the subagent in a frame of the CLI), the reply `done` and the `result` with `subagent_stats`. `lines.jsonl` holds the lines from `system/init` to the `result`; `meta.json` lists the changes of the copy. |
| `thinking-summary/` | **Recorded live, cut** (issue #490): one turn with `--thinking-display summarized` and the model `opus`. `lines.jsonl` holds the lines from `message_start` to the `result`: the start of the `thinking` block, 21 `thinking_delta` events with a `system/thinking_tokens` line before each one, the signature, the `assistant` line with the same text, then the text. The lines `system/init`, `system/status` and `rate_limit_event` are left out. `meta.json` lists the changes of the copy. |
