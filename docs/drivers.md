# Driver findings

This file records what the M0 spikes (PRD 13) prove about each agent CLI. Each spike fills its part. Issue #20 then uses this file to replace every *verify* in PRD 5 and PRD 6.2.

Rules for an entry:

- Record only what a spike tested. State the CLI version and the date.
- Quote the exact flag, method name, event name or JSON shape.
- When the vendor protocol differs from PRD 6.2, say so in the "Differences from the PRD" table of that provider.
- Every spike runs on the subscription login with no API key in the environment. Record the evidence of the route.
- `docs/reference/vibe-code/` holds earlier evidence. It is not a tested result for this app.

The spike code and its README are in `spikes/`.

## Environment

| Item | Value |
| --- | --- |
| Machine | macOS (the only M0 platform) |
| Rust | |
| Claude Code version | 2.1.335 (`claude --version` prints `2.1.335 (Claude Code)`) |
| Codex version | codex-cli 0.158.0 (spike #8, 2026-12-03) |
| Gemini CLI version | |

## Claude Code

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #3 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | Done. The long-lived process and the process per turn both work on the subscription login. See "Session lifecycle (#3)". | 2.1.335 | 3 Dec 2026 |
| #4 | Bus attach, MCP isolation, protocol card | | | |
| #5 | Turn control: interrupt, steer, model and effort | Done. The raw stream protocol is sufficient: the `interrupt` control request stopped 10 of 10 turns and kept the process, a second user message steers at the next tool boundary, and `set_model` and `apply_flag_settings` change model and effort with no turn. SIGINT also stops the turn, but the process exits. See "Turn control (#5)". | 2.1.335 | 3 Dec 2026 |
| #6 | Context: compaction, context usage | | | |
| #7 | Permissions: request round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | `true` (#3) | `--resume <session-id>` gave the earlier context in both process models, after an idle SIGKILL, after a SIGKILL in the middle of a turn, and from a different working directory. |
| `list_sessions` | `true` (#3). The driver must do the scan itself. | The CLI has no headless list command that this spike found. A scan of `~/.claude/projects/<directory name>/*.jsonl` gave the first prompt, the working directory and the last-active time for 12 sessions. |
| `steer` | `true` on the long-lived process. `false` with one process per turn. (#5) | A user message line that is written while a turn runs gets to the model at the next tool boundary of that turn (after the `tool_result`), and the turn gives one `result`. If the turn has no later tool boundary, the message runs as the next turn. With `"priority":"now"` it stops the running turn and runs immediately. |
| `compact` | | |
| `set_model_live` | `true` on the long-lived process (#5). With one process per turn, new flags on the next `--resume` give the same effect. | `{"subtype":"set_model","model":"sonnet"}` and `{"subtype":"apply_flag_settings","settings":{"effortLevel":"medium"}}` changed the model and the effort with no turn. The next turn ran on `claude-sonnet-5-5` with effort `medium` (`assistant` `message.model`, `get_settings`, transcript). |
| `effort_levels` | `low`, `medium`, `high`, `max`, with the same names in the CLI. The CLI has one more level, `xhigh`. The levels of each model come from `models[].supportedEffortLevels` in the `initialize` reply: two older models have no `xhigh`, and one model has no effort setting. (#5) | `--effort <level>` at launch. Real turns ran with `low`, `medium` and `high`. `max` was set and read back with no turn. `xhigh` was not tested. |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| 6.2 Start | "Session ID arrives in the init event." | True, but a long-lived process prints no event before the first user message. The `system/init` event comes after that message. Thus the driver does not know the session ID before the first turn starts, unless the caller makes the ID and passes `--session-id <uuid>`. `--session-id` works in both process models, and the ID in `system/init` and in `result` was the same as the caller's ID each time. (#3) |
| 6.2 Start | One init event for one session. | A long-lived process sends `system/init` again at the start of each turn. A process per turn sends it one time for each process. Send `SessionReady` only for the first one. (#3) |
| 6.2 Process | `claude -p --input-format stream-json --output-format stream-json --verbose`, kept open | Confirmed. `--verbose` is necessary: without it the CLI prints `Error: When using --print, --output-format=stream-json requires --verbose` and exits with 1. Text deltas need one more flag, `--include-partial-messages`. (#3) |
| 6.2 List sessions | "`--resume` accepts a session ID or a transcript path." | Confirmed for the two forms. One more fact: `--resume <session-id>` worked from a different working directory. The transcript file stayed in the directory of the first run. (#3) |
| 6.2, "Known from vibe-code" | "An ID is spent on the first attempt, also when that turn is killed." | Corrected. An ID is spent when the CLI creates the transcript file. A process that got SIGKILL 100 ms after its start created no file, and a second start with the same `--session-id` did a normal turn. A process that got SIGKILL after its `system/init` event had spent the ID. (#3) |
| 6.2, "Known from vibe-code" | "Judge a Claude turn by the result envelope (`is_error`, `subtype`)" | Use `is_error` first. With no login, the `result` has `"subtype":"success"` together with `"is_error":true`. Some failures have no `result` event: they are one line on stderr and exit code 1. (#3) |
| 6.2, shape of the driver | "One process per turn ... loses steering and graceful interrupt." | Not tested here (#5). This spike adds the measured cost: a process per turn started its first text about 0.4 s later than a warm long-lived process. (#3) |
| 5, "Agent process environment" (d) | `apiKeySource` in the init event is a candidate signal for the route. | `apiKeySource` is `"none"` on the subscription login, and it is also `"none"` when the CLI has no login. Thus `"none"` shows that no API key is in use. It does not show a login. `claude auth status` shows the login with no turn. #32 owns this subject. (#3) |
| 6.2 Interrupt | "SIGINT, or the SDK's interrupt control request." | Both stop the turn (10 of 10 runs each) and give a `result` with `terminal_reason` `aborted_tools` or `aborted_streaming`. They are not equal: after SIGINT the process exits with code 0, also the long-lived process. Only the control request `{"type":"control_request","request_id":"...","request":{"subtype":"interrupt"}}` keeps the process and the session for the next turn. (#5) |
| 6.2 Interrupt | "Feature-detect from `capabilities` in the `system/init` event." | `capabilities` does not name the basic interrupt. It names additions: `interrupt_receipt_v1` (the reply has `still_queued`), `interrupt_cancel_queued_v1` (`cancel_queued:true`), `interrupt_send_now_v1`. The basic request worked with no detection. Detect it from the `success` reply. (#5) |
| 6.2 Steer | "A further user message while a turn runs. *verify semantics*" | Confirmed, with these semantics: the message is used in the running turn at the next tool boundary. It does not stop a tool that runs. If the turn has no later tool boundary, the message is held and runs as the next turn. `"priority":"now"` on the message stops the turn and runs the message immediately. A Stop must send `"cancel_queued":true`, or a steered message that waits starts a new turn. (#5) |
| 6.2 Model and effort | "On a live session, `/model <name>` and `/effort <level>` sent as a prompt." | They work and start no model turn, but they give a `result` event (`num_turns:0`, `local_command`) that is not a turn, an error is text only, and `/model` had no effect after a `set_model` control request. Use the control requests `set_model` and `apply_flag_settings` (`effortLevel`) and read the values back with `get_settings`. (#5) |
| 6.2 Model and effort | "Launch flags at start." | `--model <name>` and `--effort <low\|medium\|high\|xhigh\|max>`. An unknown effort value is a warning on stderr and the default effort, not an error. `system/init` reports the model and never the effort. (#5) |
| 6.2, shape of the driver | "One process per turn ... loses steering and graceful interrupt." | It loses steer. It keeps a graceful interrupt: SIGINT gives a `result` with usage, removes the Bash child of the tool and exits with code 0, and `--resume` then works. It loses only the interrupt that keeps the process. (#5) |
| 6.2, fallback | "If the raw Claude stream protocol cannot interrupt or change model reliably, the fallback is a small Node sidecar" | The raw protocol did both. The sidecar is not necessary for interrupt, steer, or model and effort change. (#5) |
| 6.1 `StopReason` | An interrupted turn | The `result` of an interrupted turn has `"subtype":"error_during_execution"` and `"is_error":true`. The driver must read `terminal_reason` first (`aborted_tools`, `aborted_streaming`) and report "interrupted", not "failed". A turn that a `priority:"now"` message stopped has `"subtype":"success"`, `"is_error":false` and `terminal_reason:"aborted_tools"`. (#5) |
| 6.3 Models | "The Claude model list can possibly be read from the CLI with an `initialize` control request (*verify*)" | True. The reply has `models[]` for the login, with `supportedEffortLevels` for each model, in about 0.2 s and with no turn. It is usable at runtime in the long-lived model. It is not a documented interface: keep `providers.json` as the fallback. (#5) |
| 6.3 Effort | "`low`, `medium`, `high`, `max`" | The CLI has a fifth level, `xhigh`, between `high` and `max`. The four normalized levels map to the same names. (#5) |
| 6.2, "Known from vibe-code" | "`init.model` can differ from the model that answers" | Not seen on 2.1.335. One trap: `result.modelUsage` holds all models of the session. Use `assistant` `message.model` or `model_usage_since_last_result` for the active model. (#5) |

### Session lifecycle (#3)

Tested on 3 Dec 2026 with Claude Code 2.1.335 on macOS, on a Claude Max subscription login. The spike binary is `spikes/claude` (`spike-claude`). `spikes/README.md` tells how to run each step. The raw logs are in `spikes/logs/` (not in git). The spike spent 27 real turns, all with `--model haiku --effort low`.

#### Conditions of each run

- **Subscription login.** The harness removed `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` from each child. Neither was set in the shell.
- **Nested session.** The spike ran inside a Claude Code session. That session puts these variables in the environment: `AI_AGENT`, `CLAUDECODE`, `CLAUDE_CODE_CHILD_SESSION`, `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_EXECPATH`, `CLAUDE_CODE_MESSAGING_SOCKET`, `CLAUDE_CODE_MESSAGING_TOKEN`, `CLAUDE_CODE_SESSION_ATTENDED`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_EFFORT`, `CLAUDE_PID`. A normal app does not have them. `spike-claude` removes them from its own environment before it starts a child, so each result below is from a child without them. One control turn kept them (`SPIKE_KEEP_NESTED_ENV=1`). The stream had the same event types and the same keys in `system/init` and `result`. One difference showed: the transcript got one more line, `{"type":"derived-from", "sessions":[...]}`, that links the session to the parent session. This is a caveat on each result: no run started from a GUI app (#33).
- **Working directory.** Each child ran in a throwaway `git init` directory below `$TMPDIR`, not in this repository. `memory_paths` in `system/init` had only the `auto` entry, so no `CLAUDE.md` was loaded.
- **Arguments on each run.** `--strict-mcp-config` (PRD 6.2), no `--bare`, no `--permission-mode` flag (`system/init` reported `"permissionMode":"default"`).
- **Vendor documentation.** The spike used `claude --help` of 2.1.335 and tested behaviour. It did not read the vendor web pages again.

#### Commands

Process per turn. The prompt is plain text on stdin, then EOF:

```
turn 1:  claude -p --output-format stream-json --verbose --include-partial-messages --strict-mcp-config --model haiku --effort low --session-id <uuid>
turn 2+: claude -p --output-format stream-json --verbose --include-partial-messages --strict-mcp-config --model haiku --effort low --resume <uuid>
```

Long-lived process. Stdin stays open. Each turn is one JSON line:

```
claude -p --output-format stream-json --verbose --input-format stream-json --include-partial-messages --strict-mcp-config --model haiku --effort low [--session-id <uuid> | --resume <uuid>]
```

#### The user message line

These three shapes each started a turn on the long-lived process. The first is the smallest one that worked.

```json
{"type":"user","message":{"role":"user","content":"Reply with the word ok."}}
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Reply with the word ok."}]}}
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Reply with the word ok."}]},"parent_tool_use_id":null,"session_id":"<uuid>"}
```

A line that is not JSON stops the process: stderr gets `Error parsing streaming input line (type=unknown, 16 chars): SyntaxError`, stdout gets no event, and the exit code is 1.

#### Start and the session ID

- `system/init` holds the session ID in `session_id`. Its keys in 2.1.335: `additional_directories`, `agents`, `analytics_disabled`, `apiKeySource`, `capabilities`, `claude_code_version`, `cwd`, `fast_mode_disabled_reason`, `fast_mode_state`, `mcp_servers`, `memory_paths`, `messaging_socket_path`, `model`, `original_cwd`, `output_style`, `per_turn_effort_active`, `permissionMode`, `plugins`, `product_feedback_disabled`, `sandbox_enabled`, `served_by_anthropic`, `session_id`, `skills`, `slash_commands`, `subtype`, `terminal_slash_commands`, `tools`, `type`, `ultrathink_available`, `ultrathink_typed_raises`, `uuid`, `view_mode`, `written_at`.
- With no `--session-id`, the CLI makes the ID. With `--session-id <uuid>`, the `session_id` in `system/init` and in `result` was the caller's UUID in each run, in both process models. The spike never saw the CLI replace the ID.
- A process per turn prints `system/init` about 180 to 250 ms after its start, before the API request.
- A long-lived process prints nothing before the first user message. The spike waited 4 s with stdin open: no event, and the process stayed alive. `system/init` came 45 ms after the first message. It comes again at the start of each later turn, with the same `session_id`.
- Each event after `system/init` also has `session_id`.

#### Events of one turn

Without `--include-partial-messages` (one text reply):

```
system/init, assistant, rate_limit_event, result
```

With `--include-partial-messages`:

```
system/init, system/status, stream_event(message_start), stream_event(content_block_start),
stream_event(content_block_delta) x N, assistant, stream_event(content_block_stop),
stream_event(message_delta), stream_event(message_stop), rate_limit_event, result
```

- Text arrives as deltas only with `--include-partial-messages`. A reply of one long sentence gave 17 `content_block_delta` events and then one `assistant` event with the full text. Without the flag, the text arrives as one complete `assistant` event for each content block.
- The delta event: `{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}},"session_id":"...","parent_tool_use_id":null,"uuid":"...","api_message_id":"msg_..."}`.
- `system/status` is `{"type":"system","subtype":"status","status":"requesting",...}`. The spike saw it only with `--include-partial-messages`.
- With the flag on, the `assistant` event repeats the text of the deltas. A driver that uses deltas must not also send the text of the `assistant` event.
- A turn with a tool gave: `assistant` (one `tool_use` block), `system/task_started` (for a Bash command that runs), `user` (one `tool_result` block), `system/thinking_tokens`, then one `assistant` event for each block (`thinking`, `text`, `tool_use`). The three events had the same `message.id`. This confirms the vibe-code rule: one `assistant` event for each content block, remove duplicates by `message.id`.
- A long-lived process sent `rate_limit_event` only in its first turn. A process per turn sent it in each turn.
- The spike saw no `system/hook_started` or `system/hook_response` event. It did not pass `--include-hook-events`, and it did not check if this machine has hooks.

#### The end of a turn

The `result` event marks the end of a turn in both process models. For a good turn:

```json
{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","terminal_reason":"completed","num_turns":1,"result":"ok","session_id":"...","duration_ms":1298,"duration_api_ms":933,"ttft_ms":1274,"time_to_request_ms":364,"total_cost_usd":0.0023799,"result_index":0,"queued_turn_count":0,"usage":{...},"modelUsage":{...},"permission_denials":[],"api_error_status":null, ...}
```

- A process per turn sends nothing after `result`. It exits with code 0 about 350 to 600 ms later.
- A long-lived process sends nothing after `result` and stays alive while stdin is open (checked for 3 s after each turn, and the next turn then worked). After stdin closes, it exits with code 0 in 300 to 470 ms.
- `duration_ms` is for one turn. `duration_api_ms` and `total_cost_usd` are totals for the session: they also grew from turn to turn across `--resume` in new processes. `result_index` counts the turns of one process.
- A turn that got SIGKILL has no `result` event. Its usage is lost. This confirms vibe-code.

Results that are not a good turn:

| Case | stdout | stderr | Exit code |
| --- | --- | --- | --- |
| `--session-id` with an ID that has a transcript | no event | `Error: Session ID <uuid> is already in use.` | 1, after about 70 ms |
| `--resume` with an unknown ID | one event: `{"type":"result","subtype":"error_during_execution","is_error":true,"num_turns":0,"session_id":"<the unknown ID>", ...}`. No `system/init`. | `No conversation found with session ID: <uuid>` | 1 |
| No login (simulated, see below) | `system/init`, `assistant` with the text `Not logged in · Please run /login` and `"model":"<synthetic>"`, then `result` with `"subtype":"success","is_error":true,"terminal_reason":"api_error","api_error_status":null,"total_cost_usd":0` | empty | 1 |
| No `--verbose` | no event | `Error: When using --print, --output-format=stream-json requires --verbose` | 1 |
| A stdin line that is not JSON (`--input-format stream-json`) | no event | `Error parsing streaming input line (...)` | 1 |

In the long-lived model, the spike wrote the first user message immediately after the process start, and the "already in use" and "unknown ID" errors then came in the same way and the process exited. The spike did not test if these errors also come with no message.

#### Mapping to `DriverEvent` (PRD 6.1)

| Observed | `DriverEvent` | Notes |
| --- | --- | --- |
| `system/init` | `SessionReady { session_id }` | Use `session_id`. In a long-lived process, send `SessionReady` for the first one only. |
| The driver writes the user message (long-lived) or starts the process (per turn). `system/status` with `status:"requesting"` comes soon after. | `TurnStarted` | The stream has no event that is a clear turn start in each mode. `system/status` shows only with `--include-partial-messages`. The driver must make the turn ID itself: the stream has none. |
| `stream_event` with `event.type:"content_block_delta"` and `delta.type:"text_delta"` | `TextDelta { text }` | Needs `--include-partial-messages`. |
| `assistant` with a `text` block | `TextDelta` only when partial messages are off | With partial messages on, the text is a duplicate of the deltas. |
| `assistant` with a `tool_use` block (`id`, `name`, `input`) | `ToolCall { id, name, input }` | |
| `user` with a `tool_result` block (`tool_use_id`, `content`, `is_error`) | `ToolResult { id, ok, summary }` | `ok` is `!is_error`. |
| `result` | `TurnCompleted { turn_id, stop }`, and `Usage` | See the `StopReason` table below. |
| `result` with `is_error:true` | `Error { message, recoverable }`, then `TurnCompleted` | `message` from `result.result`, or from stderr when `result.result` is null. |
| A stderr line and exit code 1 with no `result` | `Error`, then `Exited` | Session ID in use, bad arguments, bad input line. |
| stdout closes and the process exits | `Exited { code }` | In the per-turn model, an exit with code 0 after a `result` is normal and is not an `Exited` for the session. |
| `system/thinking_tokens`, `assistant` with a `thinking` block, `system/task_started`, `rate_limit_event`, the other `stream_event` types | none | `rate_limit_event` is evidence for the route (#32). |

`StopReason`, from the cases that the spike saw:

| `result` fields | `StopReason` |
| --- | --- |
| `is_error:false`, `subtype:"success"`, `stop_reason:"end_turn"`, `terminal_reason:"completed"` | completed |
| `is_error:true`, `terminal_reason:"api_error"` (no login) | failed |
| `is_error:true`, `subtype:"error_during_execution"` (resume of an unknown ID) | failed |
| No `result` (the process was killed) | The driver must supply the reason (killed or crashed). |

Not seen in this spike: a turn that stops at a limit, an interrupted turn (#5), a refused permission (#7).

#### Two turns and the context

The same three prompts ran in each process model: "Remember the code word zebra-41. Reply with the word ok.", "What is the code word? Reply with only the code word.", "Reply with the word ok." Turn 2 answered `zebra-41` in the two models, in two runs of each.

#### Kill and resume

| Case | What the spike did | Result |
| --- | --- | --- |
| Idle kill | Long-lived process with `--session-id`, one turn ("Remember the code word walrus-77"), SIGKILL while idle. Then a new long-lived process with `--resume <id>`. | The new turn answered `walrus-77`. The session ID stayed the same. `--resume` works together with `--input-format stream-json`. |
| Kill in the middle of streamed text | Process per turn, SIGKILL after 5 text deltas (the numbers 1 to 20 had arrived), 1.3 s after the start. | The transcript held the user prompt and no assistant text. The text that had streamed is lost. `--resume <id>` then worked. The CLI added a synthetic assistant message (`"model":"<synthetic>"`, text `No response requested.`) after the prompt that had no answer. The agent knew the first prompt and said that it had written no numbers. |
| Kill in the middle of a tool call | Process per turn with `--allowedTools "Bash(sleep *)"`, SIGKILL after the `tool_use` event and before its `tool_result`. | The transcript ended with the `assistant` `tool_use` line. Each complete block before it was there (one `tool_use`, its `tool_result`, a `thinking` block, a `text` block). On `--resume`, the CLI added a `tool_result` with `is_error:true` and the text `[Tool call interrupted: the session ended before this call's result was recorded, so its outcome is unknown. ...]`, then the synthetic `No response requested.` message. The agent said correctly which call had no result. |
| Kill while a Bash command runs | The same, with `--allowedTools "Bash(python3 *)"` and a Python command that sleeps for 53 s. SIGKILL 4 s after the `tool_use` event. | The `zsh` process of the tool and its Python child stayed alive. Their parent became PID 1, and they had their own process group. The spike killed them by hand. This is input for #18. |

The transcript gets one line for each complete content block, not for each delta. Thus a kill loses only the block that was in progress.

The session was usable after each kill. The CLI repaired the transcript at the resume. `Capabilities.resume` is `true`.

#### The rule "an ID is spent"

- After a good turn, a second start with the same `--session-id` fails: `Error: Session ID <uuid> is already in use.`, exit code 1, no event on stdout. This is the same in both process models.
- After a SIGKILL in the middle of a turn, the same.
- After a SIGKILL 100 ms after the start (before `system/init`), no transcript file existed, and a second start with the same `--session-id` did a normal turn.
- Thus: the ID is spent when the transcript file exists. The recovery for the driver: record that it attempted the ID. On the next start, try `--resume <id>`. If the result is `error_during_execution` with `No conversation found with session ID`, start again with `--session-id <id>`.

#### Resume and the working directory

- `--resume <session-id>` from a second throwaway directory worked, and the agent had the context.
- `--resume <path of the transcript .jsonl>` from the second directory also worked. The session ID stayed the same.
- In both cases the transcript file stayed in the transcript directory of the first working directory. The new lines in it have the second directory in `cwd`. The transcript directory of the second directory got no `.jsonl` file.
- Limit of this test: the two directories were siblings below `$TMPDIR` and were separate git repositories. The spike did not test a session from a different user or a different `CLAUDE_CONFIG_DIR`.

#### Two resumes of one session at the same time

The spike started two processes with `--resume` of one session at the same time. The CLI did not refuse. The two turns completed with exit code 0. The transcript then had two user lines with the same `parentUuid`: a branch. The driver must keep the rule "one turn per session at a time" itself. The spike did not test which branch a later resume follows.

#### List sessions

The CLI help shows no command that lists sessions for a script (`--resume` with no value opens an interactive picker). The spike reads the transcript files. `spike-claude list --dir <dir>` does this with no turn and no process.

- **Location.** `~/.claude/projects/<directory name>/<session-id>.jsonl`. `claude auth status` prints the base as `projectsDirectory`. With `CLAUDE_CONFIG_DIR` set, the base is `$CLAUDE_CONFIG_DIR/projects`.
- **Directory name.** The absolute working directory, with symlinks resolved, where each character that is not an ASCII letter or digit becomes `-`. Tested with `/`, `_` and `-`. Example: `/private/var/folders/ab/c_d/T/agentrooms-spike3-45ffe0f3` gives `-private-var-folders-ab-c-d-T-agentrooms-spike3-45ffe0f3`. On macOS, `$TMPDIR` starts with `/var`, and the CLI uses `/private/var`. Two different paths can give the same name, so check `cwd` in the file.
- **Filter to one working directory.** Read only the directory with that name. The first `cwd` in each file was the directory where the session started.
- **Session ID.** The file name without `.jsonl`. Each line also has `sessionId`.
- **First prompt.** The first line with `"type":"user"` where `message.content` is a string or has a `text` block, and `isMeta` and `isSidechain` are not true. A prompt from a text stdin has a newline at its end. A line with `"type":"queue-operation","operation":"enqueue"` holds the same text in `content` and comes earlier. A line `{"type":"last-prompt","lastPrompt":"..."}` holds the last prompt.
- **Working directory.** `cwd` on the `user`, `assistant` and `attachment` lines. It can change in one file after a resume from a different directory.
- **Last-active time.** The largest `timestamp` (ISO 8601, UTC) in the file. The file modification time was the same or up to 3 s later, because the last lines of a file have no `timestamp`.
- **Line types seen.** `session-owner`, `queue-operation`, `user`, `assistant`, `attachment`, `data-flow-records`, `atis-latch`, `api-request-shape`, `api-request-blob`, `api-request`, `last-prompt`, `cost-state`, and `derived-from` (nested session only). A parser must ignore the types that it does not know.
- **Size.** A session of one short turn was 204 kB in 31 lines, because the file holds the system prompt and the API request. A list must not load each file fully into memory for a long time; a real driver can stop after the first prompt and read the end of the file for the time.
- **Personal data.** The `session-owner` line holds `accountUuid` and `organizationUuid`. An `attachment` line of type `session_context` holds the e-mail address of the user. The app must not log or export these lines.
- **Sessions with no file.** A process that was killed before it created the transcript leaves no session.

`Capabilities.list_sessions` is `true`, with the scan done by the driver. The file format is not a documented interface, so the scan can break in a later CLI version.

#### Process model comparison (input to #19)

The times are wall-clock milliseconds on one machine, with `--model haiku --effort low`, a context of 3 short turns, and `--include-partial-messages`. "First text" is the first `text_delta`. There are few samples, and the network time changes from turn to turn, so read the numbers as approximate.

| Subject | One process per turn | One long-lived process |
| --- | --- | --- |
| Command | `claude -p --output-format stream-json --verbose ... --session-id <uuid>` for turn 1, `--resume <uuid>` for each later turn | The same with `--input-format stream-json`, and `--session-id <uuid>` or `--resume <uuid>` one time |
| Prompt | Plain text on stdin, then EOF | One JSON line for each turn: `{"type":"user","message":{"role":"user","content":"..."}}` |
| Works on the subscription login | Yes | Yes |
| Two turns with context | Yes (2 runs) | Yes (2 runs) |
| Start of the measurement | Process start | The write of the user message |
| Time to `system/init` | 183 to 243 ms | 6 to 45 ms in a warm turn. 174 to 214 ms when the message is written at process start. |
| Time to first text, each sample | 1415, 1328, 1199, 1242, 1357, 1109 (median about 1285) | Warm turns: 896, 865, 899, 838, 1264 (median 896). Turn 1 with the message written at process start: 1316, 1222, 1362. |
| `time_to_request_ms` in `result` (CLI time before the API request) | 111 to 364 | 9 to 46 in a warm turn |
| Startup cost for each turn | About 0.2 s to `system/init`, and about 0.4 s more to first text than a warm long-lived turn. Also 350 to 600 ms from `result` to the exit, which the next turn must wait for if it must not overlap. | None after turn 1. Turn 1 costs the same as a process per turn. |
| Events | `system/init` and `rate_limit_event` in each turn | `system/init` in each turn, `rate_limit_event` in turn 1 only. The other events are the same. |
| End of a turn | `result`, then EOF and exit code 0 | `result`. The process stays alive and silent. |
| Session ID before the first turn | Known if the caller passes `--session-id` | Known only if the caller passes `--session-id`. With no flag, the ID arrives in `system/init` after the first message. |
| Session ID rules | `--session-id` on turn 1 only. A second use fails with "already in use". `--resume` on each later turn. The ID stays the same. | `--session-id` or `--resume` at the process start. The same "already in use" error. The ID stays the same after `--resume`. |
| Idle cost | No process between turns | One process for each agent stays in memory. Memory use was not measured. |
| After a kill while idle | Does not apply: no process is alive | `--resume <id>` in a new process has the full context |
| After a kill in a turn | `--resume <id>` works. The block in progress is lost. No `result`, so no usage. | Tested only for the idle kill. The transcript mechanism is the same, so the result in the middle of a turn is expected to be the same, but it was not tested. |
| A crash of the process | Affects one turn | Affects the session until the driver starts a new process with `--resume` |
| Steer, interrupt, permission round trip, live model change | Not tested (#5, #7). A process whose stdin is closed cannot receive a message. | Not tested (#5, #7). Stdin is open, and `system/init` lists `capabilities` such as `interrupt_receipt_v1` and `interrupt_send_now_v1`. |

What this spike shows for #19: both models work and have the same session and resume rules. The long-lived process saves about 0.4 s for each turn and can be replaced at any idle moment by `--resume`. The process per turn needs no idle process and no stdin protocol. The decision depends on #5 and #7, which this spike did not test.

Not tested in the comparison: a second user message while a turn runs, a long context (the resume cost can grow with the transcript size), a larger model, memory use, and several agents at the same time.

#### No login

The spike did not log out. It simulated a CLI with no login by pointing `CLAUDE_CONFIG_DIR` at an empty directory for one child. This is an approximation of a real logout.

- `claude auth status` printed JSON with `"loggedIn": false, "authMethod": "none"` and exit code 0. With the real configuration it printed `"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "subscriptionType": "<plan>"`. This command spends no turn.
- A turn gave `system/init` (with `"apiKeySource":"none"`), an `assistant` event with the text `Not logged in · Please run /login`, and a `result` with `"is_error":true`, `"subtype":"success"`, `"terminal_reason":"api_error"`. The exit code was 1. The transcript of that turn went to the empty directory, not to the real configuration.

#### Evidence of the route

Each good turn had these values:

- `system/init`: `"apiKeySource":"none"`.
- `rate_limit_event`: `{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796662800,"rateLimitType":"seven_day","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"seven_day":{"resetsAt":1796662800,"status":"allowed","utilization":0.22}}}}`. Only the `seven_day` window showed. vibe-code recorded `five_hour` and `seven_day`.
- `result.modelUsage.<model>`: `"provider":"firstParty","costBasis":"list"`.
- `claude auth status`: `"authMethod": "claude.ai"`, `"subscriptionType": "<plan>"`.

The spike hit no rate limit.

#### "Known from vibe-code", checked on 2.1.335

| Bullet | Result |
| --- | --- |
| Process model: a process per turn is proven, the long-lived process is not | Both now proven. See the comparison. |
| Arguments: `--verbose` is necessary with `stream-json` under `-p` | Confirmed, with the error text above. |
| Prompt on stdin | Confirmed that a prompt on stdin works, with `--allowedTools <one value>` as the last argument. The spike did not test a positional prompt, so the "variadic flag takes the prompt" fact is not tested. |
| Session ID minted by the caller; "the CLI's id wins" | Confirmed that `--session-id` works. The CLI never gave a different ID in `system/init` or `result`. Reading the ID from the event is still the safe rule. |
| A session ID is spent on the first attempt | Corrected: spent when the transcript file exists. See "The rule 'an ID is spent'". |
| Resume is `--resume <uuid>` | Confirmed. Fork (`--fork-session`) and `--continue` were not tested. |
| A killed session can resume | Confirmed, and the content after a kill is now measured. See "Kill and resume". |
| One turn per session at a time | Confirmed as a rule for the driver. The CLI does not enforce it. |
| Judge a turn by the result envelope | Confirmed with one correction: read `is_error` before `subtype`. The spike saw no non-zero exit with a good result. |
| One `assistant` event for each content block, same `message.id` | Confirmed. The repeat of usage and "`result.result` holds only the final message" were not checked. |
| Partial text: `--include-partial-messages`, `stream_event`, `content_block_delta`, `text_delta` | Confirmed. |
| Other events: `system/init`, `system/hook_started`, `system/hook_response`, `user` (tool_result), `rate_limit_event` | `system/init`, `user` and `rate_limit_event` seen. No hook event seen. New in this spike: `system/status`, `system/thinking_tokens`, `system/task_started`. |
| Logged out shows as a failed first turn | Confirmed in the simulation. `claude auth status` gives a check with no turn. |
| Version drift in `system/init` and `result` | `system/init` has `additional_directories` and `original_cwd`. The key lists for 2.1.335 are above (`system/init`) and in the fixture (`result`). The spike did not compare them with the vibe-code fixtures key by key. |
| `init.model` can differ from the model that answers (vibe-code section 8) | Not seen: `--model haiku` gave `claude-haiku-5-5` in `system/init`, in the `assistant` message and in `modelUsage`. |

#### Fixture

`spikes/fixtures/claude-2.1.335/` holds one recorded turn (`--include-partial-messages`, prompt "Reply with the word ok."). Personal paths were replaced by hand. See `SCRUB.md` in that directory.

### Turn control (#5)

Tested on 3 Dec 2026 with Claude Code 2.1.335 on macOS, on a subscription login. The spike binary is `spikes/claude/src/bin/spike-claude-5.rs` (`spike-claude-5`). `spikes/README.md` tells how to run each step. The raw logs are in `spikes/logs/` (not in git). The spike spent 52 real turns: 48 on `haiku` with effort `low`, and 4 on `sonnet`. Most turns were stopped after one model request. This is more than the 30 turns that were planned. The 10 runs of each interrupt mechanism needed about 27 turns, and about 10 turns were lost to errors in the test code.

#### Conditions of each run

- **Subscription login.** The harness removed the API-key variables from each child. None was set in the shell. See "Evidence of the route" at the end of this section.
- **Nested session.** The spike ran inside a Claude Code session. `spike-claude-5` removes the nested-session variables (`CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_PID`, `CLAUDE_EFFORT`, `AI_AGENT`) before it starts a child. No run started from a GUI app (#33).
- **Working directory.** Each child ran in a new `git init` directory below `$TMPDIR`.
- **Arguments.** Long-lived process:

  ```
  claude -p --output-format stream-json --verbose --include-partial-messages --strict-mcp-config --input-format stream-json --mcp-config <file> --tools Bash --allowedTools "mcp__bus__slow,mcp__bus__echo,Bash(python3 *)" --model haiku --effort low
  ```

  One process per turn: the same without `--input-format stream-json`, with `--session-id <uuid>` or `--resume <uuid>`, and the prompt as plain text on stdin, then EOF. The steer steps add `--replay-user-messages`.
- **MCP.** `<file>` has mode 0600 and holds one server, the test MCP server of `spikes/mcp-test-server`: `{"mcpServers":{"bus":{"type":"http","url":"http://127.0.0.1:<port>/mcp/<token>"}}}`. `system/init` reported `"mcp_servers":[{"name":"bus","status":"connected","source":"dynamic"}]` and the tools `Bash`, `mcp__bus__echo`, `mcp__bus__slow`, `mcp__bus__whoami`.
- **Long turns.** Three types: the MCP tool `slow` with `seconds=25`; the Bash command `python3 -c "import time; time.sleep(51)"`; a story of 700 words (streamed text). Note: the CLI refuses a Bash command that is only `sleep 47` (`Blocked: standalone sleep 47`), so the spike uses Python.
- **Sources.** Tested behaviour, `claude --help`, and the schema text that is in the CLI binary (`strings`). The spike did not read the vendor web pages. Each statement below is from a real run, unless it says "from the schema text".

#### Control requests on stdin

The long-lived process accepts control requests on stdin between and during turns. One request is one JSON line:

```json
{"type":"control_request","request_id":"<any string>","request":{"subtype":"<name>", ...}}
```

The reply is one stdout line with the same `request_id`:

```json
{"type":"control_response","response":{"subtype":"success","request_id":"<id>","response":{...}}}
{"type":"control_response","response":{"subtype":"error","request_id":"<id>","error":"<text>","error_code":"<code>", ...}}
```

The subtypes that the spike tested: `initialize`, `interrupt`, `set_model`, `apply_flag_settings`, `get_settings`. None of them starts a model turn. A request needs no earlier `initialize` request.

#### Interrupt with the control request

Request and reply:

```json
{"type":"control_request","request_id":"spike5-1","request":{"subtype":"interrupt"}}
{"type":"control_response","response":{"subtype":"success","request_id":"spike5-1","response":{"still_queued":[]}}}
```

Result: 10 of 10 interrupts of a running turn stopped the turn. The process stayed alive each time, and a later turn on the same process completed. The spike checked this on each of the 4 processes with a last turn (the reply was `ok`, `"subtype":"success"`), and each later run on a process was also a new turn that started normally.

| Where the interrupt came | Runs | `terminal_reason` | `stop_reason` |
| --- | --- | --- | --- |
| The MCP tool `slow` was running | 5 | `aborted_tools` | `tool_use` |
| A Bash command was running | 2 | `aborted_tools` | `tool_use` |
| Text was streaming | 2 | `aborted_streaming` | `null` |
| The model request after a tool error was in progress | 1 | `aborted_streaming` | `tool_use` |

- **Time.** The reply came 0 to 13 ms after the request. The `result` came 3 to 35 ms after the request.
- **Events of an interrupted tool call**, in this sequence: the `control_response`; a `user` event with a `tool_result` block (`is_error:true`); a `user` event with the text `[Request interrupted by user for tool use]`; the `result`. Nothing comes after the `result`.
- **The `tool_result` text**: `The user doesn't want to proceed with this tool use. The tool use was rejected (...). STOP what you are doing and wait for the user to tell you how to proceed. Correction to the text above: this call was stopped while running, not refused before it ran. It may have run in part or in full, ...`.
- **Events of interrupted text**: the `control_response`; an `assistant` event with the text that had streamed (for example `The Keeper of the Narrow Light\n\nFor for`); a `user` event with the text `[Request interrupted by user]`; the `result`.
- **The Bash child.** Before the interrupt, `pgrep` showed the `zsh` process of the tool and its Python child. 1.5 s after the interrupt, both were gone (2 of 2 runs). Compare with SIGKILL of the CLI in #3, where they stayed alive.
- **Interrupt with no running turn** (5 runs, not planned: in 2 runs the agent had refused to call the tool, and in 3 runs the text had ended before the interrupt, so the turn had ended). The reply was the same `success` with `still_queued:[]`. No `result` event came. The next turn ran normally. Thus the driver must not wait for a `result` after an interrupt if the turn has ended.
- **`reason`** in the request: from the schema text only, not tested.

The final event of an interrupted turn (keys shortened):

```json
{"type":"result","subtype":"error_during_execution","is_error":true,"stop_reason":"tool_use","terminal_reason":"aborted_tools","num_turns":3,"duration_ms":2545,"duration_api_ms":842,"errors":["[ede_diagnostic] result_type=user last_content_type=n/a stop_reason=tool_use"],"queued_turn_count":0,"result_index":0,"total_cost_usd":0.0013107,"usage":{...},"modelUsage":{...},"model_usage_since_last_result":{...},"permission_denials":[],"session_id":"..."}
```

It has no `result` key. It has usage, so an interrupted turn keeps its usage. A turn that gets SIGKILL loses it (#3).

`StopReason` for PRD 6.1. Read `terminal_reason` before `is_error`:

| `result` fields | `StopReason` |
| --- | --- |
| `terminal_reason` is `aborted_tools` or `aborted_streaming`, with `subtype:"error_during_execution"`, `is_error:true` | interrupted (by the `interrupt` control request or by SIGINT) |
| `terminal_reason:"aborted_tools"`, with `subtype:"success"`, `is_error:false`, `result:""` | interrupted (by a user message with `priority:"now"`, see "Steer") |
| `terminal_reason:"completed"` | completed (#3) |
| `terminal_reason:null`, `num_turns:0`, a `local_command` key | Not a turn: the reply to a slash command. See "Model and effort on a live session". |

This corrects the rule of #3 "use `is_error` first": an interrupted turn has `is_error:true` and `subtype:"error_during_execution"`, the same as a failed resume. The driver must not report it as failed.

#### Interrupt with SIGINT

Result: 10 of 10 SIGINT signals stopped the turn, and the process then exited. 7 runs were on a long-lived process (3 in the tool `slow`, 3 in streamed text, 1 in a Bash command). 3 runs were on a process per turn (one of each type).

- The events were the same as for the control request, with the same `result` fields (`error_during_execution`, `is_error:true`, `aborted_tools` or `aborted_streaming`). The `result` came 10 to 51 ms after the signal.
- stdout then closed, and the process exited with **code 0**, 455 to 825 ms after the signal. stderr was empty. The long-lived process did not stay alive, although stdin was open.
- The Bash child was gone after the signal (2 of 2 runs).
- The `tool_result` text was shorter than with the control request: it ends at `...wait for the user to tell you how to proceed.` and does not have the sentence `Correction to the text above: this call was stopped while running`. After a resume, the agent said that the command "never ran". That statement is wrong: the command had run for 1.5 s. With the control request, the text tells the agent that the call can have run in part.
- Resume after SIGINT: `--resume <id>` in a new process worked (2 runs), and the agent knew the last tool call.

Which mechanism is reliable: both stopped the turn in 10 of 10 runs. Only the control request keeps the process. SIGINT is a graceful stop of the process: it gives a `result` with usage and removes the tool child, then the process exits.

#### Interrupt while a user message waits

`interrupt_receipt_v1` and `interrupt_cancel_queued_v1` are in `capabilities`. Tested with a turn in the tool `slow` and a second user message (with a `uuid`) in the queue:

| Request | Reply `response` | What happened |
| --- | --- | --- |
| `{"subtype":"interrupt"}` | `{"still_queued":["<uuid of the second message>"]}` | The turn stopped (`aborted_tools`). The second message then ran as a turn of its own, immediately. |
| `{"subtype":"interrupt","cancel_queued":true}` | `{"cancelled":["<uuid>"],"still_queued":[]}` | The turn stopped. The second message got `command_lifecycle` `cancelled` and did not run. The process was silent after that. |
| `{"subtype":"interrupt","send_now":true,"message_uuid":"<uuid>"}` | `{"send_now":"stopped","still_queued":["<uuid>"]}` | The same as the plain interrupt: the turn stopped and the second message ran. |
| The same `send_now` request when no message waited | `{"send_now":"nothing_waiting","still_queued":[]}` | Nothing stopped. The running turn continued. |

Thus a Stop in the app must send `cancel_queued:true` if the driver has steered a message that has not started. Without it, the steered message starts a new turn after the stop.

#### `capabilities`, `messaging_socket_path` and `per_turn_effort_active`

`capabilities` in `system/init` (and in the `initialize` reply) of 2.1.335, in each turn:

```json
["interrupt_receipt_v1","interrupt_cancel_queued_v1","interrupt_send_now_v1","interrupt_requeue_taken_v1","msg_lifecycle_v1","request_marker_lists_v1","ask_user_question_unanswered_v1","lifecycle_wakeup_source_v1","sdk_mcp_tools_list_changed","sdk_mcp_manifests","mcp_read_resource_v1","mcp_tool_ui_meta_v1","ui_surface_v1","mcp_call_result_not_for_model_v1","mcp_call_soft_error_result_v1","mcp_call_check_permissions_v1","voice_call_talk_line_v1","withdrawn_files_note_v2","withdrawn_tools_v1","ui_pane_widget_v1","reload_plugins_refuse_if_busy_v1","get_usage_detached_v1","silent_resend_files_v1","lifecycle_idle_v1","comment_images_v1"]
```

| Item | What it does | Evidence |
| --- | --- | --- |
| The `interrupt` control request | Stops the running turn. | Tested. No capability names the request itself. The capabilities below name additions to it. Thus the driver cannot feature-detect the basic interrupt from `capabilities`. It can detect it from a `success` reply. |
| `interrupt_receipt_v1` | The reply to `interrupt` has `still_queued`: the UUIDs of the user messages that stay in the queue. | Tested, see the table above. |
| `interrupt_cancel_queued_v1` | `interrupt` accepts `cancel_queued:true` and the reply has `cancelled`. | Tested. |
| `interrupt_send_now_v1` | `interrupt` accepts `send_now:true` (with `message_uuid`), and the reply has `send_now`: `stopped`, `delivering` or `nothing_waiting`. The schema text marks it as internal. | `stopped` and `nothing_waiting` tested. `delivering` not seen. The app does not need it: a user message with `priority:"now"` does the same in one step. |
| `interrupt_requeue_taken_v1` | A user message can have `requeue_if_interrupted_within_ms`. | From the schema text only. Not tested. |
| `msg_lifecycle_v1` | A user message that has a `uuid` gets `command_lifecycle` events. See "Steer". | Tested (the events came). The spike did not test a CLI without the capability. |
| `messaging_socket_path` | The value was `/tmp/cc-socks/<pid of the CLI>.sock`. The directory has mode 0700 and holds one Unix socket (mode 0600) for each Claude Code process of the user. The code in the binary names it a messaging socket between Claude Code sessions, and the parent session passes `CLAUDE_CODE_MESSAGING_SOCKET` and `CLAUDE_CODE_MESSAGING_TOKEN` to its children. | The path and the file type were seen. **The protocol was not tested.** It has no documentation, it needs a token, and the app does not need it: stdin does interrupt, steer and model change. The driver must ignore it. |
| `per_turn_effort_active` | `true` in each `system/init`. From the schema text: the CLI sends the effort with each turn, so a change of effort does not rewrite the cached prefix. The event `system/per_turn_effort_changed` reports a change to `false`. | The value was seen. The spike changed the effort between turns and the next request used the new value. The event was not seen. |

#### Steer: a second user message while a turn runs

The second message is a normal user message line on stdin (#3). With a `uuid` on the line, the CLI reports the state of the message. With `--replay-user-messages`, the CLI prints the message again on stdout (`"isReplay":true`) at the moment the model gets it:

```json
{"type":"user","message":{"role":"user","content":"New instruction: put the word pineapple in your final reply."},"uuid":"<uuid>"}
{"type":"command_lifecycle","command_uuid":"<uuid>","state":"queued","uuid":"...","session_id":"...","written_at":"..."}
```

`state` values seen: `queued`, `started`, `completed`, `cancelled`.

| Case | Tested semantics | Events that show it |
| --- | --- | --- |
| A plain message while a tool runs. The turn had two tool calls (12 s and 3 s). The message came 2 s after the first call started. | **Used in the running turn**, at the next tool boundary. The running tool was not stopped. The message got to the model together with the result of the first tool, 10 s later. The turn made the second tool call and ended with `done, pineapple`. One `result` for the two messages. | `command_lifecycle` `queued` at once. After the `tool_result` of the first call: the replay of the message, then `started`. One `result` (`num_turns:3`). Then `completed` for the two UUIDs. No second `system/init`. |
| A plain message while text streams (a turn with no tool call) | **Held until the turn ends.** Then it runs as a new turn. The first reply did not change. | `queued` at once. The first `result`. Then `completed` (first), `started` (second), a new `system/init`, the replay, and a second `result`. |
| A message with `"priority":"now"` while a tool runs | **Stops the turn** and runs immediately as a new turn. The agent got an error result for the stopped tool call and called the tool again. | 3 ms after `queued`: a `tool_result` with `is_error:true` and the text `The tool call was interrupted before a result was received. It may or may not have completed on the server ...`. Then a `result` with `"subtype":"success","is_error":false,"terminal_reason":"aborted_tools","result":""`. Then `cancelled` (first), `started` (second), `system/init`, and a normal turn. |

- `priority` accepts `now`, `next` and `later` (from the schema text). `next` and `later` were not tested.
- A turn that takes a message at a tool boundary gives one `result` only. Thus the driver must not count one `result` for each message that it wrote. `command_lifecycle` `completed` or the `user_message_uuids` key of the `result` tells which messages a turn answered.
- The second message does not stop a running tool, unless it has `priority:"now"`. An urgent message (PRD 7) thus waits for the tool that runs. The longest wait is the run time of that tool.
- In the one-process-per-turn model, stdin is closed, so steer is not possible.
- Not tested: a steer message while the model streams text in a turn that later calls a tool; images; two steer messages in one turn.

`Capabilities.steer` is `true` for the long-lived process, with these semantics: taken at the next tool boundary, or run as the next turn when the turn has no later tool boundary.

#### Model and effort at launch

- Flags: `--model <alias or full name>` and `--effort <low|medium|high|xhigh|max>` (`claude --help`). They work in both process models.
- `--effort bogus` is not an error. stderr gets `Warning: Unknown --effort value 'bogus' — ignoring it and using the default effort. Valid values: low, medium, high, xhigh, max.` and the session runs with `medium` (from `get_settings`, model `haiku`).
- In the one-process-per-turn model, each `--resume` can have different flags. Tested: turn 1 with `--model haiku --effort low`, turn 2 with `--resume <id> --model sonnet --effort medium`. Turn 2 ran on `claude-sonnet-5-5` with effort `medium`.

How to read the values back:

| Value | Where | Notes |
| --- | --- | --- |
| Model | `system/init` `model`, at the start of each turn | The full name (`claude-haiku-5-5` for `haiku`). It showed the new model in the first turn after each change. |
| Model | `assistant` `message.model` | The model that answered. `<synthetic>` for a message that the CLI made (slash command reply). |
| Model | `result` `model_usage_since_last_result` (keys) | Only the models of this turn. |
| Model | `result` `modelUsage` (keys) | **All models of the session until now**, also after a `--resume`. After a change from `haiku` to `sonnet` it had the two keys. Do not use it to find the active model. |
| Model and effort | The reply to `{"subtype":"get_settings"}`: `response.response.applied.model` and `applied.effort` | No turn. Works before the first turn. This is the only place on the stream that reports the effort. The reply also holds the settings files of the user (`effective`, `sources`): do not log it. |
| Effort | The transcript file: the `api-request` line has `params.output_config.effort`, and the `assistant` line has `effort` and `perTurnEffort` | The spike used this as proof that the API request had the effort. It is not a stream event. |

`system/init` has no `effort` key. The stream events of a turn do not report the effort.

The mismatch between `init.model` and the model that answers (vibe-code, 2.1.307): **not seen** on 2.1.335. In each real turn of this spike, `system/init` `model`, `assistant` `message.model` and the keys of `model_usage_since_last_result` were the same: `claude-haiku-5-5` for `--model haiku`, and `claude-sonnet-5-5` for `sonnet`. The one difference that can look like a mismatch is `modelUsage`, which is a total for the session.

#### Model and effort on a live session

Control requests (long-lived process). Neither starts a model turn:

```json
{"type":"control_request","request_id":"spike5-2","request":{"subtype":"set_model","model":"sonnet"}}
{"type":"control_response","response":{"subtype":"success","request_id":"spike5-2","response":{"model":"claude-sonnet-5-5"}}}

{"type":"control_request","request_id":"spike5-3","request":{"subtype":"apply_flag_settings","settings":{"effortLevel":"medium"}}}
{"type":"control_response","response":{"subtype":"success","request_id":"spike5-3"}}
```

- After the two requests, `get_settings` gave `applied.model:"claude-sonnet-5-5"` and `applied.effort:"medium"`. The next turn had `claude-sonnet-5-5` in `system/init`, in `assistant` `message.model` and in `model_usage_since_last_result`. The transcript had `output_config.effort:"medium"` for that request. The turn before had `claude-haiku-5-5` and `low`.
- `set_model` also prints one `user` event before the reply: `<local-command-stdout>Set model to \`sonnet (claude-sonnet-5-5)\`</local-command-stdout>` with `"isReplay":true` and `"local_command_run":{"command":"model","args":"sonnet"}`.
- A model that does not exist: `{"subtype":"error","error":"Model 'no-such-model-spike5' not found","error_code":"not_found","model":"claude-sonnet-5-5"}`. The model did not change.
- `"model":"default"` set the model to `claude-opus-5-5`, the `default` row of the model list. It is not the model of the launch flag.
- `apply_flag_settings` with `"effortLevel":"bogus"` replies `success` and changes nothing. Read `get_settings` after the request to confirm the effort.
- The change holds for the process. The spike did not test if a later `--resume` in a new process keeps it. The driver must pass the flags again at each process start.

Slash commands as prompts (the mechanism of PRD 6.2), sent as a normal user message with the content `/model sonnet` or `/effort medium`:

- They work on a new process, and they do **not** start a model turn. The stream gives `system/init`, an `assistant` event with `"model":"<synthetic>"`, and a `result` with `"subtype":"success","is_error":false,"num_turns":0,"stop_reason":null,"duration_ms":6,"duration_api_ms":0,"local_command":"model"` and `"result":"Set model to \`Sonnet 5.5\` for this session only"`. `get_settings` then showed the new model and effort, and the next real turn ran on `claude-sonnet-5-5` with `medium`.
- The driver must not report this `result` as a turn of the agent.
- An error is text only: `/effort bogus` gives the same `success` result with `"result":"Unknown option: bogus. Options: low, medium, high, xhigh, max, auto, ultracode [on|off]"`.
- **`/model` has no effect after a `set_model` control request.** Seen 2 times. After `set_model haiku`, the prompt `/model sonnet` replied `Set model to \`Sonnet 5.5\` for this session only`, but `get_settings` still gave `claude-haiku-5-5`. In the other run (`set_model sonnet`, then `/model haiku`), the next real turn ran on `claude-sonnet-5-5`. `/effort` still worked after `apply_flag_settings`.

Recommendation: use `set_model` and `apply_flag_settings`, not the slash commands. They give a reply with an error code, they make no false `result`, and the two mechanisms must not be mixed.

`Capabilities.set_model_live` is `true` for the long-lived process. In the one-process-per-turn model there is no live session: the driver passes new flags on the next `--resume`, which gives the same effect at the next turn.

#### Effort levels

The CLI has five levels: `low`, `medium`, `high`, `xhigh`, `max`. The names of the normalized levels of PRD 6.3 map to the same names:

| Normalized (PRD 6.3) | Claude Code value |
| --- | --- |
| `low` | `low` |
| `medium` | `medium` |
| `high` | `high` |
| `max` | `max` |
| none | `xhigh` (between `high` and `max`) |

Which levels each model accepts comes from `supportedEffortLevels` in the model list of the `initialize` reply (2.1.335, this login):

| Models (`value`) | `supportedEffortLevels` |
| --- | --- |
| `default`, `opus`, `fable`, `sonnet`, `haiku`, `claude-fable-5-1`, `claude-sonnet-5`, `claude-opus-5`, `claude-fable-5`, `claude-opus-4-8`, `claude-opus-4-7` | `low`, `medium`, `high`, `xhigh`, `max` |
| `claude-opus-4-6`, `claude-sonnet-4-6` | `low`, `medium`, `high`, `max` |
| `claude-haiku-4-5-20251001` | Absent, and `supportsEffort` is absent: no effort setting |

What was tested with a real turn: `low` on `haiku`, `medium` and `high` on `sonnet` (the transcript showed each value in the API request). `max` was set on a live session and `get_settings` reported it, but no turn ran with it. `xhigh` was not tested. The spike did not test a level that the model list does not give for a model.

`Capabilities.effort_levels` for the models that this login lists as aliases (`opus`, `fable`, `sonnet`, `haiku`): `low`, `medium`, `high`, `max`. The driver must take the levels of each model from the model list, because some models have no `xhigh` and one has no effort.

#### The `initialize` control request and the model list

```json
{"type":"control_request","request_id":"spike5-1","request":{"subtype":"initialize"}}
```

- The reply came after 168 ms, as the first stdout line. It spends no turn. After stdin closed, the process exited with code 0 and no `result`. This confirms vibe-code.
- Keys of `response.response`: `account`, `agents`, `analytics_disabled`, `available_output_styles`, `capabilities`, `claude_code_version`, `commands`, `current_permission_mode`, `fast_mode_disabled_reason`, `fast_mode_state`, `feedback_mode`, `hook_on_failure_supported`, `hooks_when_unanswered_kept`, `ide_rc_auto_enable_gate`, `models`, `other_hook_ask_outranks_host`, `output_style`, `pid`, `remote_control_auto_connect_default`, `remote_control_auto_enable`, `remote_control_auto_on_by_default`, `remote_control_available`, `sandbox_enabled`, `session_state`, `user_output_styles_dir`.
- `models[]` has 14 rows. Keys of a row: `value`, `resolvedModel`, `displayName`, `description`, `supportsEffort`, `supportedEffortLevels`, and more `supports*` flags. Example: `{"value":"haiku","resolvedModel":"claude-haiku-5-5","displayName":"Haiku 5.5","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"], ...}`.
- `account` holds the e-mail address and the organization of the user. Do not log the reply.

Is the model list usable at runtime (PRD 6.3)? **Yes, in the long-lived model.** It costs no turn and about 0.2 s, on the process that the session uses. It gives what the UI needs: the value for `--model` or `set_model`, a display name, and the effort levels of each model. Limits: it is not a documented interface, so the parser must fail closed and `providers.json` must stay as the fallback. The list is for the login of the user, so it can differ between users. In the one-process-per-turn model it needs one more short process.

#### Interrupt compared with kill and resume (input to #19)

| Subject | `interrupt` control request, long-lived process | SIGINT, either process model | SIGKILL, then `--resume` (#3) |
| --- | --- | --- | --- |
| The turn stops | Yes, 10 of 10 | Yes, 10 of 10 | Yes |
| Final event | `result`, `terminal_reason` `aborted_tools` or `aborted_streaming` | The same `result` | None |
| Usage of the stopped turn | In the `result` | In the `result` | Lost |
| Time to the end of the turn | 3 to 35 ms | 10 to 51 ms to the `result`, 455 to 825 ms to the exit | Immediate |
| The process after it | Alive. The next turn starts with no start-up cost. | Exits with code 0 | Dead |
| Next turn | A user message on the same process | A new process with `--resume <id>` (worked) | A new process with `--resume <id>` (worked, #3) |
| What the agent knows about the stopped tool call | A `tool_result` that says the call was stopped while it ran and can have run in part | A `tool_result` that says the call was rejected. The agent then said that it never ran. | At the resume, the CLI adds a `tool_result`: `[Tool call interrupted: the session ended before this call's result was recorded, so its outcome is unknown. ...]` |
| Text that had streamed | An `assistant` event with the partial text comes before the `result` | The same | Lost: the transcript has no assistant text (#3) |
| The Bash child of the tool | Gone (2 of 2) | Gone (2 of 2) | Stays alive, parent PID 1 (#3, #18) |
| A message that waits in the queue | Runs after the stop, or is cancelled with `cancel_queued:true` | Not tested | Does not apply |
| Platform | A line on stdin: portable | A Unix signal (PRD 5, "Interrupt": awkward on Windows) | Portable |

The stopped MCP call: the spike did not check what the test MCP server saw when the CLI stopped a `slow` call.

#### Is the raw protocol sufficient? (input to #19)

**Yes.** The raw stream-json protocol of `claude -p --input-format stream-json` did interrupt (10 of 10), steer, and model and effort change with no SDK and no Node sidecar. The sidecar fallback of PRD 6.2 is not necessary for these functions.

What each process model gives:

| Function | Long-lived process | One process per turn (stdin closed) |
| --- | --- | --- |
| Interrupt that keeps the session warm | Yes: the `interrupt` control request | No |
| Graceful stop with a `result` and usage | Yes | Yes: SIGINT. The process exits with code 0. |
| Steer | Yes | No |
| Model and effort change | Yes: `set_model`, `apply_flag_settings`, for the next turn | Yes: new flags on the next `--resume` |
| Read the model and effort with no turn | Yes: `get_settings` | No stream method. The driver knows the flags that it passed. |
| Model list with no turn | Yes: `initialize` on the same process | One more short process |

Thus only steer needs the long-lived process. The PRD statement that one process per turn "loses steering and graceful interrupt" is half correct: it loses steer, and it keeps a graceful interrupt through SIGINT.

A third shape is possible and was not tested as a full session model: one process per turn that is started with `--input-format stream-json` and whose stdin stays open until the `result`. The control requests were tested only on a process that runs several turns.

#### Evidence of the route

- `system/init` in each turn: `"apiKeySource":"none"`, `"served_by_anthropic":true`.
- The `initialize` reply: `account` had the keys `apiProvider` (`"firstParty"`), `email`, `organization` and `subscriptionType`. It had no `apiKeySource` and no `tokenSource`. This is signal 1 of #32 for the subscription login.
- `get_settings`: `applied.apiProvider:"firstParty"`.
- `rate_limit_event` in the first turn of each process: `"status":"allowed"`, `"rateLimitType":"seven_day"`, `"isUsingOverage":false`. `utilization` went from 0.27 to 0.29 during the spike (eight spikes ran at the same time).
- `model_usage_since_last_result.<model>`: `"provider":"firstParty","costBasis":"list"`.
- The spike hit no rate limit.

#### "Known from vibe-code", checked on 2.1.335

| Bullet | Result |
| --- | --- |
| `init` advertises `interrupt_receipt_v1`, `interrupt_send_now_v1` and `messaging_socket_path` | Confirmed, and tested. See the capabilities table. |
| Stop in vibe-code is SIGKILL, with no `result` | A graceful stop exists in both process models: SIGINT gives a `result` and exit code 0. |
| No steering | Steer works on the long-lived process. |
| `--model <value>`, `--effort <low\|medium\|high\|xhigh\|max>` | Confirmed. An unknown effort value is a warning, not an error. |
| `per_turn_effort_active: true` | Confirmed. |
| Model list from an `initialize` control request | Confirmed: 168 ms, exit code 0, no `result`. `models[]` now also has `supportsEffort` and `supportedEffortLevels`. |
| `init.model` can differ from the model that answers | Not seen on 2.1.335. |

#### Not tested

- The protocol of `messaging_socket_path`.
- `priority` `next` and `later`, `requeue_if_interrupted_within_ms`, the `reason` member of `interrupt`, the `cancel_async_message` control request.
- A real turn with effort `xhigh` or `max`, and an effort level that a model does not support.
- A model that the login cannot use, and a fallback model (`--fallback-model`).
- If a live model change holds after `--resume` in a new process.
- Interrupt of a subagent, of a background Bash task, and of a turn that waits for a permission reply (#7).
- What the MCP server sees when a tool call is stopped.
- A session with a long context, a larger model in a long turn, and several agents at the same time.
- A start from a GUI app (#33), Linux, and Windows.

#### Fixtures

`spikes/fixtures/claude-2.1.335/turn-control/` holds nine recorded runs, each with `stdin.jsonl`, `stdout.jsonl`, `timeline.jsonl` and `meta.json`. `README.md` in that directory lists them and tells what was replaced.

## Codex

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #8 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | Pass on `codex app-server`. All steps work on the subscription login. See "Session lifecycle (#8)". Not tested: resume of a thread from the interactive CLI, persistence of a sandbox that is not the default. | codex-cli 0.158.0 | 2026-12-03 |
| #9 | Bus attach, MCP isolation, protocol card | | | |
| #10 | Turn control: interrupt, steer, model and effort | | | |
| #11 | Context: compaction, context usage | | | |
| #12 | Permissions: approval round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | `true` | `thread/resume {threadId}` on a new process, after SIGKILL of the old process when idle and in the middle of a turn. The next turn gave the code word from turn 1. Logs `codex-lifecycle-b-*`, `codex-lifecycle-c-*`. |
| `list_sessions` | `true` | `thread/list {cwd, sourceKinds}` returned the thread of that working directory with `preview`, `cwd`, `updatedAt`. Log `codex-list-*`. |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| 6.2 Start | `initialize`, `initialized`, then `thread/start` | Correct. The thread ID is `result.thread.id` of `thread/start`. A thread has no rollout file until its first turn starts. `thread/resume` of a thread with no turn fails with `no rollout found for thread id <id>`. Thus a session ID is durable only after the first turn. |
| 6.2 Resume | `thread/resume` | Correct. A new process must call `thread/resume` before `turn/start`. Without it, `turn/start` fails with `-32600 thread not found: <id>`. |
| 6.2 List sessions | `thread/list` | Correct, with a condition. With no `sourceKinds`, the list holds only threads with the source `cli` or `vscode`. A thread from `codex exec` has the source `exec` and is in the list only when `sourceKinds` includes `exec`. A thread that this app starts through app-server has the source `vscode`. |
| 6.2 Model and effort | `model` on `thread/start`, `effort` on `turn/start` | Correct. `effort` on one `turn/start` also applies to the later turns and stays after `thread/resume`. `thread/start` has no `effort` member, but `config: {"model_reasoning_effort": "<level>"}` on `thread/start` sets it. |
| 6.2 "Known from vibe-code" | `codex exec resume` does not inherit model, effort, working directory or sandbox. Check whether `thread/resume` does. | `thread/resume` keeps model, effort, working directory and approval policy. The sandbox was `read-only` before and after, and `read-only` is also the default here, so the spike does not prove that the sandbox persists. `codex exec resume` still does not keep model, effort or working directory. |
| 6.2 Subscription route | `planType` from `account/rateLimits/read`. *verify* | `account/read` is a better signal: `{"account":{"type":"chatgpt","planType":"<plan>",...}}` with a login, `{"account":null,"requiresOpenaiAuth":true}` with no login. `account/rateLimits/read` also gives `planType`, and fails with `-32600` with no login. Issue #32 owns the final answer. |
| 6.1 `StopReason` | `TurnCompleted { turn_id, stop: StopReason }` | The PRD does not define the variants of `StopReason`. Codex gives `turn.status`: `completed`, `interrupted`, `failed` (and `inProgress` before the end). `failed` has `turn.error.codexErrorInfo`. |

### Session lifecycle (#8)

Tested on 3 December 2026 with codex-cli 0.158.0 on macOS, on the subscription login (ChatGPT plan). The spike code is `spikes/codex/`. The raw logs are in `spikes/logs/` (not in git). Scrubbed recordings are in `spikes/fixtures/codex-0.158.0/`. The spike spent 18 real turns.

The source of the protocol facts is, in this order: the tested behaviour, the schema that the CLI prints (`codex app-server generate-ts --out <dir>` and `codex app-server generate-json-schema --out <dir>`), and the vendor page (all 172,679 characters were read). The three agree for each fact below, unless the text says otherwise.

#### Subscription route evidence

- The harness removed `CODEX_API_KEY` and `OPENAI_API_KEY` from each child process. No API-key variable was in the parent shell.
- `account/read {}` returned `{"account":{"type":"chatgpt","email":"...","planType":"<plan>"},"requiresOpenaiAuth":true,"workspaceRouting":{"backendOrigin":"https://chatgpt.com",...}}`.
- `account/rateLimits/read` returned `rateLimits.planType: "<plan>"` with `primary: {usedPercent, windowDurationMins: 10080, resetsAt}`.
- The server also sent the notification `account/updated {"authMode":"chatgpt","planType":"<plan>"}` in each process.
- `getAuthStatus {"includeToken":false,"refreshToken":false}` returned `{"authMethod":"chatgpt","authToken":null,"requiresOpenaiAuth":true}`.
- The `codex exec --json` stream has no account or auth member. On that route, the only evidence is the removed variables.

#### Process, framing and handshake

- Start: `codex app-server`, with pipes for stdin, stdout and stderr. No other argument is necessary. `--listen stdio://` is the default.
- Framing: one JSON value on each line, in both directions. The server sends no `jsonrpc` member. The server accepts a request with or without `"jsonrpc":"2.0"`.
- A request is `{"method","id","params"}`. The spike used numeric IDs from 0. A response is `{"id","result"}` or `{"id","error":{"code","message"}}`.
- A notification from the server is `{"method","params","emittedAtMs"}`. The member `emittedAtMs` is at the top level, not in `params`. The generated schema does not show it.
- A message with `method` and `id` is a request from the server. The spike saw none in 10 app-server turns (see "Requests from the server").
- The server sent no stdout line that was not JSON. Log lines go to stderr, with ANSI colour codes. A client line that is not JSON gets no response. The server logs `Failed to deserialize JSONRPCMessage` on stderr and continues.
- Handshake:

  ```json
  {"id":0,"method":"initialize","params":{"clientInfo":{"name":"agent-rooms-spike","title":"Agent Rooms spike","version":"0.0.0"}}}
  {"id":0,"result":{"userAgent":"agent-rooms-spike/0.158.0 (...)","codexHome":"/Users/USER/.codex","platformFamily":"unix","platformOs":"macos"}}
  {"method":"initialized","params":{}}
  ```

- A request before `initialize` gets `{"code":-32600,"message":"Not initialized"}`.
- `initialize` with no `clientInfo` gets `{"code":-32600,"message":"Invalid request: missing field `clientInfo`"}`. The connection stays not initialised.
- A second `initialize` gets `{"code":-32600,"message":"Already initialized"}`.
- A request after the `initialize` response and before the `initialized` notification got a normal result. The spike sends `initialized` in all real runs, as the vendor page says.
- An unknown method gets `-32600` with the list of all method names in the message.
- Time: the `initialize` response came 16 to 35 ms after the start of the process.
- `clientInfo.name` becomes the `originator` of each thread that the client starts.

#### `thread/start`

Request and the members of the result that the driver needs:

```json
{"id":3,"method":"thread/start","params":{"cwd":"/abs/path","sandbox":"read-only","developerInstructions":"End each reply with the word ZETA."}}
{"id":3,"result":{"thread":{"id":"01a23d5e-6a9e-7d51-b91e-5c4da67de26f","sessionId":"<same>","preview":"","status":{"type":"idle"},"path":"/Users/USER/.codex/sessions/2026/12/03/rollout-2026-12-03T11-25-27-<id>.jsonl","cwd":"/abs/path","source":"vscode","originator":"agent-rooms-spike","cliVersion":"0.158.0","createdAt":1796325927,"updatedAt":1796325927,"turns":[]},"model":"gpt-6-astra","modelProvider":"openai","cwd":"/abs/path","instructionSources":[],"approvalPolicy":"on-request","approvalsReviewer":"user","sandbox":{"type":"readOnly","networkAccess":false},"reasoningEffort":"high"}}
```

- The thread ID is `result.thread.id`. It is a UUIDv7 that the server makes. The client cannot choose it. The notification `thread/started {thread}` has the same ID.
- All parameters are optional. Tested parameters: `cwd`, `model`, `sandbox` (`"read-only"`; the schema also has `"workspace-write"` and `"danger-full-access"`), `approvalPolicy` (`"never"`; default here `"on-request"`), `developerInstructions`, `config` (`{"model_reasoning_effort":"low"}`).
- With only `cwd`, the result showed the defaults of this machine: the default model, `reasoningEffort: "high"` (from the user's `config.toml`), `approvalPolicy: "on-request"`, `sandbox: {"type":"readOnly"}`.
- `developerInstructions` works. Each reply of the thread ended with `ZETA`, also after `thread/resume` and also on `codex exec resume` of the same thread. The spike did not send it again. This is a candidate channel for the protocol card (#9 decides).
- `instructionSources` was `[]`, because the working directory was a new directory with `git init` and no `AGENTS.md`.
- `baseInstructions` exists in the schema. Not tested.
- A thread with no turn has no rollout file. `thread/resume` of it on a new process fails: `{"code":-32600,"message":"no rollout found for thread id <id>"}`.

#### `turn/start` and the notifications of a turn

```json
{"id":4,"method":"turn/start","params":{"threadId":"<thread id>","input":[{"type":"text","text":"Remember this code word: PLUM-42. Reply with the word ok.","text_elements":[]}],"effort":"low"}}
{"id":4,"result":{"turn":{"id":"01a23d5e-6ae6-7210-819a-0a521a72ff58","items":[],"itemsView":"notLoaded","status":"inProgress","error":null,"startedAt":null,"completedAt":null,"durationMs":null}}}
```

- The turn ID is `result.turn.id`. The response came 1 to 16 ms after the request.
- `effort` is optional. The schema also has `model`, `cwd`, `approvalPolicy`, `sandboxPolicy` on `turn/start`, each "for this turn and subsequent turns". Only `effort` was tested.

The notifications of one plain turn, in order (all have `params.threadId`; all but `thread/status/changed` and `turn/*` also have `params.turnId`):

| Notification | `params` (short) | `DriverEvent` (PRD 6.1) |
| --- | --- | --- |
| `thread/started` | `{thread}`. After `thread/start`, not in a turn. | `SessionReady { session_id: thread.id }`. The `thread/start` result has the same ID earlier. |
| `thread/status/changed` | `{threadId, status:{type:"active",activeFlags:[]}}`, then `{type:"idle"}` at the end, or `{type:"systemError"}` after a failed turn | None. |
| `turn/started` | `{threadId, turn:{id, status:"inProgress", startedAt, ...}}` | `TurnStarted { turn_id: turn.id }` |
| `item/started` | `{threadId, turnId, startedAtMs, item:{type:"userMessage", id, content:[...]}}` | None. |
| `item/completed` | The same, with `completedAtMs` | None. |
| `item/started` | `item:{type:"agentMessage", id:"msg_...", text:"", phase:"final_answer"}`. `phase` is `"commentary"` for text before a tool call. | None. |
| `item/agentMessage/delta` | `{threadId, turnId, itemId, delta:"ok"}` | `TextDelta { text: delta }` |
| `item/completed` | `item:{type:"agentMessage", id, text:"ok ZETA", phase}`. The full text. | None, or a check of the sum of the deltas. |
| `item/started` | `item:{type:"commandExecution", id:"exec-...", command:"/bin/zsh -lc 'echo spike-tool-check'", cwd, status, commandActions:[...]}` | `ToolCall { id: item.id, name: "commandExecution", input: {command, cwd} }` |
| `item/completed` | `item:{type:"commandExecution", id, status:"completed", aggregatedOutput:"spike-tool-check\n", exitCode:0, durationMs}` | `ToolResult { id: item.id, ok: exitCode == 0, summary }` |
| `thread/tokenUsage/updated` | `{threadId, turnId, tokenUsage:{last:{totalTokens,inputTokens,cachedInputTokens,cacheWriteInputTokens,outputTokens,reasoningOutputTokens}, total:{...}, modelContextWindow:258400}}`. One for each model request. Also one directly after `thread/resume`. | `Usage`. `last` is the last request, `total` is the sum for the thread. Issue #11 decides the exact mapping. |
| `error` | `{threadId, turnId, willRetry, error:{message, codexErrorInfo, additionalDetails}}` | `Error { message, recoverable: willRetry }` |
| `warning` | `{threadId, message}` | None, or a log line. |
| `turn/completed` | `{threadId, turn:{id, status, error, items:[<last agentMessage>], itemsView:"summary", startedAt, completedAt, durationMs}}` | `TurnCompleted { turn_id: turn.id, stop }` |
| process exit | | `Exited { code }` |

Other notifications that arrived and that the driver can ignore for the lifecycle:

- With `threadId`: `mcpServer/startupStatus/updated {name:"codex_apps", status:"starting"|"ready"}` (after each `thread/start` and `thread/resume`; `codex_apps` is a server of the CLI itself), `thread/goal/cleared` (after `thread/resume`).
- With no `threadId`: `remoteControl/status/changed`, `account/updated`, `account/rateLimits/updated` (after each model request), `deprecationNotice`.

Not seen in this spike: `item/reasoning/*` (no reasoning item arrived at effort `low`), `item/commandExecution/outputDelta`, `mcpToolCall` items (#9), `turn/diff/updated`, `turn/plan/updated`, `thread/compacted` (#11).

Text streams. Turn 2 of the lifecycle run gave 6 `item/agentMessage/delta` notifications for the text `PLUM-42 ZETA`. A long reply arrives in groups of deltas every 0.2 to 0.4 s.

End of turn and stop reason:

| `turn.status` in `turn/completed` | When the spike saw it | `StopReason` |
| --- | --- | --- |
| `completed` | Each normal turn. `turn.error` is `null`. | Completed |
| `failed` | The turn with no login. `turn.error` is `{message, codexErrorInfo:{"httpConnectionFailed":{"httpStatusCode":401}}, additionalDetails}`. Before it: 9 `error` notifications with `willRetry: true`, then one with `willRetry: false`. | Failed |
| `interrupted` | Not seen live (`turn/interrupt` is #10). Seen in the history of a thread whose process was killed in a turn. | Interrupted |

The schema lists these other values of `codexErrorInfo`: `contextWindowExceeded`, `usageLimitExceeded`, `rateLimitExceeded`, `serverOverloaded`, `unauthorized`, `badRequest`, `sandboxError`, `internalServerError`, `other`, and more. The spike hit no rate limit, so the form of a rate-limit failure is not tested.

#### Two turns on one thread

- Turn 1: `Remember this code word: PLUM-42. Reply with the word ok.` Reply: `ok ZETA`.
- Turn 2: `What is the code word? Reply with the code word only.` Reply: `PLUM-42 ZETA`.
- The thread has one turn at a time in this test. A second `turn/start` while a turn runs is #10.

#### Several threads on one process

- Two `thread/start` calls on one process, with different `cwd` values, gave two threads.
- Two `turn/start` requests, sent one directly after the other, ran at the same time. The deltas of the two turns arrived interleaved.
- Each turn notification has `params.threadId`. No text went to the wrong thread (`alpha ...` for thread A, `beta ...` for thread B).
- `thread/loaded/list {}` returned the two IDs: `{"data":["<A>","<B>"],"nextCursor":null}`.
- Time to first delta: 3.2 s and 3.7 s. A single turn takes 2.3 to 3.3 s.
- Not tested: more than two threads, and the effect of one thread that waits for an approval on the other threads.

#### Kill and resume

All kills are SIGKILL of the app-server process (`Child::kill`).

**Kill when the thread is idle.** On a new process:

```json
{"id":2,"method":"thread/resume","params":{"threadId":"01a23d5e-6a9e-7d51-b91e-5c4da67de26f"}}
```

- The result has the same form as the `thread/start` result, and `thread.turns` holds the full history: 2 turns, each with `status: "completed"` and the items `userMessage` and `agentMessage`.
- The response came 21 to 30 ms after the request.
- The next turn (`Reply with the code word again, and nothing else.`) gave `PLUM-42 ZETA`. The context is intact.
- The server sends `deprecationNotice`: full history in the `thread/resume` result is deprecated. The schema gives the replacement: `excludeTurns: true`, then `thread/turns/list` and `thread/items/list`. Not tested.
- `thread/read {threadId, includeTurns: true}` on the new process, before the resume, returned the same turns with `status: {"type":"notLoaded"}`. It does not load the thread.

**Kill in the middle of a turn.** The spike sent a long prompt and killed the process after 8 text deltas (`one\ntwo\nthree\nfour\n`). On a new process, `thread/resume {threadId}`:

- The call succeeds. `thread.status` is `{"type":"idle"}`.
- `thread.turns` has 4 turns. The first 3 are `completed`. The killed turn has `status: "interrupted"`, `error: null`, and one item: the `userMessage`. The partial text of the agent is not in the history.
- The next turn (`What is the code word? Reply with the code word only.`) gave `PLUM-42 ZETA`. The thread is usable and the earlier context is intact.
- No repair step was necessary.
- For the supervisor: after a crash, the prompt of the killed turn is in the thread, and the reply is not. A delivery that was `in_turn` must be sent again (PRD 7.4). The agent then sees that prompt two times.

**Settings after `thread/resume` with only `threadId`.**

| Setting | Value at start | Default on this machine | Value in the `thread/resume` result | Persists |
| --- | --- | --- | --- | --- |
| Model | `gpt-6-luna` (`model` on `thread/start`) | `gpt-6-astra` | `gpt-6-luna` | Yes |
| Effort | `low` (`config.model_reasoning_effort` on `thread/start`; in a second run, `effort` on the first `turn/start`) | `high` | `low` | Yes |
| Working directory | `cwd` on `thread/start` | The process directory | The same `cwd`. The new process had a different process directory. | Yes |
| Approval policy | `never` | `on-request` | `never` | Yes |
| Sandbox | `read-only` | `read-only` | `{"type":"readOnly","networkAccess":false}` | Not proven. The value is the same as the default. Issue #12 must test `workspace-write`. |
| Developer instructions | `End each reply with the word ZETA.` | None | The replies after the resume end with `ZETA`. | Yes |

- The rollout file confirms this: each `turn_context` line of the thread has the same `model`, `effort`, `cwd`, `sandbox_policy` and `approval_policy`, before and after the resumes.
- An override on `thread/resume` works: `thread/resume {threadId, cwd: "<other dir>"}` returned `cwd: "<other dir>"`. The schema also has `model`, `sandbox`, `approvalPolicy`, `config`, `developerInstructions`. Only `cwd` was tested, and no turn ran with it.
- `thread/resume` of an unknown ID fails: `{"code":-32600,"message":"no rollout found for thread id <id>"}`.

#### `thread/list`

```json
{"id":4,"method":"thread/list","params":{"cwd":"/abs/path","sourceKinds":["cli","vscode","exec","appServer"]}}
{"id":4,"result":{"data":[{"id":"...","preview":"Remember this code word: PLUM-42. Reply with the word ok.","cwd":"/abs/path","createdAt":1796325927,"updatedAt":1796326077,"recencyAt":1796326072,"status":{"type":"notLoaded"},"source":"vscode","originator":"agent-rooms-spike","model":"gpt-6-astra","reasoningEffort":"low","path":"...","cliVersion":"0.158.0","turns":[]}],"nextCursor":null,"backwardsCursor":"2026-12-03T19:27:33.011Z"}}
```

- Fields for PRD 4, F3: the first prompt is `preview`. The working directory is `cwd`. The last-active time is `updatedAt` (Unix seconds). `recencyAt` is the start of the last turn.
- `cwd` filters by exact path. It accepts one path or an array of paths. With the `cwd` of the lifecycle run, the result held 1 thread. With no filter, it held all threads.
- `sourceKinds` selects by source. With no `sourceKinds`, the list holds the sources `cli` and `vscode` only. The 2 threads from `codex exec` were in the list only with `sourceKinds` that includes `exec`.
- The source of a thread that the spike started through app-server is `vscode`, not `appServer`.
- Other tested parameters: `limit`, `sortKey: "updated_at"` (default `created_at`, newest first). `nextCursor` was `null` each time (8 threads in all). Pagination is not tested.
- `turns` is always `[]` in a list result. `status` is `notLoaded` for a thread that the process has not loaded.
- The response came in 7 ms.
- Threads of the interactive CLI: this machine has one thread from the interactive `codex` TUI (`originator: "codex-tui"`, from November 2026). It is in `thread/list {}`, with the source `vscode`. `{"sourceKinds":["cli"]}` returned no thread. The spike did not resume that thread, because a resume writes to the user's rollout file. So "an interactive thread is in the list" is tested for one thread, and "an interactive thread can be resumed" is not tested.
- A thread from `codex exec` can be resumed through app-server: `thread/resume` returned its 6 turns and the next turn gave the code word. The source stays `exec`.

#### Requests from the server

- No request from the server arrived in 10 app-server turns. That includes one turn in which the agent ran `echo` in the read-only sandbox with `approvalPolicy: "never"`.
- The plain turns ran with the default `approvalPolicy: "on-request"`. They ran no tool, so they do not show when an approval request arrives.
- The schema lists these requests: `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `item/permissions/requestApproval`, `item/tool/requestUserInput`, `mcpServer/elicitation/request`, `item/tool/call`, `account/chatgptAuthTokens/refresh`, `attestation/generate`, and the old `applyPatchApproval` and `execCommandApproval`. Issue #12 tests them.

#### No login

Tested with `CODEX_HOME` set to an empty directory. The login of the user was not changed. Issue #32 owns this question.

- `initialize` succeeds. `thread/start` succeeds and returns a thread.
- `account/read {}` returns `{"account":null,"requiresOpenaiAuth":true,"workspaceRouting":null}`. This is a check with no turn.
- `getAuthStatus` returns `{"authMethod":null,"authToken":null,"requiresOpenaiAuth":true}`.
- `account/rateLimits/read` fails: `{"code":-32600,"message":"codex account authentication required to read rate limits"}`.
- `turn/start` succeeds. The turn then fails after 15 s: 9 `error` notifications with `willRetry: true` (`"Reconnecting... 2/5"`, `codexErrorInfo: {"responseStreamDisconnected":{"httpStatusCode":401}}`), one `warning`, `thread/status/changed {type:"systemError"}`, one `error` with `willRetry: false`, and `turn/completed` with `status: "failed"` and `codexErrorInfo: {"httpConnectionFailed":{"httpStatusCode":401}}`.
- `codex exec --json` with no login: the same retries as top-level `error` events, then `{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: ..."}}`. The exit code is 1.
- An expired login is not tested.

#### The route with one process for each turn (`codex exec`)

Exact arguments. The prompt goes on stdin, then stdin closes. The harness removes the API-key variables.

```text
codex exec --json -m <model> -c model_reasoning_effort="low" -s read-only --skip-git-repo-check -C <cwd> -o <file> -
codex exec resume <thread id> --json -m <model> -c model_reasoning_effort="low" --skip-git-repo-check -
```

The stdout of a new thread with one turn (all 4 lines):

```json
{"type":"thread.started","thread_id":"01a23d5f-486e-7501-8217-a1db3854f010"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"ok"}}
{"type":"turn.completed","usage":{"input_tokens":13570,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0}}
```

- The thread ID is `thread_id` of `thread.started`. `codex exec resume` prints the same event with the same ID.
- Events seen: `thread.started`, `turn.started`, `item.started`, `item.completed`, `turn.completed`, `turn.failed`, top-level `error`. Item types seen: `agent_message`, `command_execution`, `error`.
- An `agent_message` item has only `item.completed`. A `command_execution` item has `item.started` (`status: "in_progress"`) and `item.completed` (`status: "completed"`, `exit_code`, `aggregated_output`).
- No event has a turn ID. Item IDs are `item_0`, `item_1`, and they start again from 0 in each process.
- Two turns: turn 1 on `codex exec` (`ok`), turn 2 on `codex exec resume <id>` (`PLUM-42`). The context is intact.
- The approval policy of a thread on this route is `never` (from the `turn_context` lines of the rollout file). There is no approval round trip on this route.

Each bullet of "Known from vibe-code" in issue #8, on 0.158.0:

| vibe-code note | Result on 0.158.0 |
| --- | --- |
| app-server start: only `app-server`, stdio pipes | Confirmed. |
| Framing: one JSON value on each line, no `jsonrpc` member, numeric IDs | Confirmed. New: the server also accepts a `jsonrpc` member. Notifications have a top-level `emittedAtMs`. |
| Message types by `method` and `id` | Confirmed for responses and notifications. No request from the server arrived. |
| `initialize` needs `clientInfo`, then `initialized`; without `clientInfo` each call fails with `-32600 Not initialized` | Confirmed. The error for the bad `initialize` is `-32600 Invalid request: missing field `clientInfo``. Later calls get `-32600 Not initialized`. Correction: a request directly after the `initialize` response, before `initialized`, succeeded. |
| One handshake for all callers | Confirmed in part: a request before `initialize` fails with `Not initialized`. |
| Lines that are not JSON on stdout | None seen. The log lines go to stderr. Keep the rule to skip such lines. |
| Messages larger than the pipe buffer arrive in parts | Not tested as such. The harness reads full lines. The longest line (a `thread/resume` result with 6 turns) parsed correctly. |
| A dead child is visible only by its exit | Confirmed: after SIGKILL the only signal is the end of stdout and the exit status. |
| Old builds have no `app-server` | Not tested. |
| Subscription login works for `initialize`, `account/rateLimits/read`, `model/list` | Confirmed. New: model turns also work over app-server on the subscription login. |
| `codex exec` new thread arguments | Confirmed. |
| `codex exec resume` arguments; the last `-` is required | The arguments work. Correction: the `-` is not required when stdin is a pipe. Without it, the CLI printed `Reading prompt from stdin...` on stderr and ran the turn. |
| `resume` accepts neither `-C` nor `-s` | Confirmed: `error: unexpected argument '-C' found`, and the same for `-s`. |
| `resume` takes the working directory from the process | Confirmed. A resume from a different directory recorded that directory as `cwd` in `turn_context`. |
| `resume` does not inherit `-m` or the effort | Confirmed. A resume with no `-m` and no effort ran with the default model and the effort of `config.toml` (`high`), not with the values of the thread (`gpt-6-luna`, `low`). New: the stream then has `{"type":"item.completed","item":{"type":"error","message":"This session was recorded with model `gpt-6-luna` but is resuming with `gpt-6-astra`. ..."}}`. The turn completes. |
| The sandbox of `resume` defaults to read-only | Not proven. The thread was `read-only` from the start. Issue #12 must test `workspace-write`. |
| The thread ID comes from `thread.started`; fallback `session id:` line | `thread.started` confirmed. With `--json`, no `session id:` line was on stdout or on stderr. Stderr was empty in each normal run. |
| Events on the exec stream | Confirmed for the events and item types listed above. Not seen: `reasoning`, `web_search`, `file_change`, `mcp_tool_call`, `todo_list`. |
| No text deltas on the exec route | Confirmed. The text arrives one time, in `item.completed`. |
| Only `turn.failed` fails a turn; a top-level `error` is not fatal | Confirmed with no login: 10 top-level `error` events (9 retries and the last failure) came before `turn.failed`. An item of type `error` (the model warning) is also not fatal. Correction for this case: the exit code was 1, not 0. |
| Old `-o` file | Not tested. The `-o` file held the last message (`ok`). The driver does not need `-o`, because `item.completed` has the text. |
| No thread list on this route; one rollout file for each thread | Confirmed: `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<local time>-<thread id>.jsonl`. Each resume appends to the same file. `thread/list` over app-server lists these threads with `sourceKinds: ["exec"]`. |
| State after a kill: not measured | Measured. See the comparison table. |
| No login check | Confirmed for exec: the first signal is the failed turn. app-server has `account/read`. |
| Token arithmetic (`docs/reference/vibe-code/codex.md`, section 8): `turn.completed.usage` is the sum for the turn | Different on 0.158.0. On one thread, `usage.input_tokens` was 13,570 after turn 1, 27,164 after turn 2, 45,255 after turn 3 and 89,254 after turn 5. Each turn was one model request of 13,000 to 22,000 input tokens. Thus `usage` is the sum for the thread, not for the turn. Issue #11 must confirm this. |

#### Comparison of the two process models (input to #19)

"Long-lived" is one `codex app-server` process for the life of the member. "One process for each turn" is `codex exec`, then `codex exec resume <id>`. Both ran on the subscription login. Times are wall-clock times on one machine, with effort `low` and short prompts. The sample is small (10 turns on app-server, 8 on `codex exec`).

| Question | Long-lived (`codex app-server`) | One process for each turn (`codex exec`) |
| --- | --- | --- |
| Runs on the subscription login | Yes. Evidence: `account/read`, `planType`. | Yes. No evidence in the stream. |
| Cost to start | Process start to `initialize` response: 16 to 35 ms. `thread/start`: 44 to 73 ms. `thread/resume`: 21 to 30 ms. | Process start to `thread.started`: 38 to 70 ms for 7 runs, 188 ms for one run. |
| Time to first text, turn 1 of a new thread | 2.9 s (default model), 2.3 s (`gpt-6-luna`), from `turn/start` to the first delta | 2.3 s (`gpt-6-luna`), from process start to the `agent_message` item |
| Time to first text, later turns | 3.2 s on a warm process. 2.9 s and 3.3 s for the first turn after `thread/resume` on a new process. 2.4 s on `gpt-6-luna`. | 3.3 s, 3.2 s, 2.5 s. 5.1 s for one resume of a thread with a larger context on the default model. |
| What "first text" is | The first `item/agentMessage/delta`. The reply was short, so the full text came 0.05 to 0.9 s later. | The complete message. There is no earlier signal. For a long reply, the user sees nothing until the message is complete. |
| Time from the end of the turn to a free process | 0. The process stays. | 0.6 to 1.1 s from `turn.completed` to the exit of the process. |
| Text streaming | Yes: `item/agentMessage/delta`. | No. |
| Turn ID | Yes: `turn.id`. | No. |
| Tool events | `item/started` and `item/completed` with `commandExecution`. | `item.started` and `item.completed` with `command_execution`. |
| Token usage | `thread/tokenUsage/updated`: `last`, `total` and `modelContextWindow`. | `turn.completed.usage`: the sum for the thread. No context window. |
| Settings on resume | `thread/resume {threadId}` keeps model, effort, working directory, approval policy and developer instructions. Sandbox not proven. | The caller must send `-m` and the effort again and must start the process in the working directory. `-C` and `-s` are not accepted. Developer instructions of the thread stay. |
| Approval round trip | Requests from the server exist in the schema. Not tested (#12). | Not possible. The approval policy is `never`. |
| Several threads | Several threads on one process, with turns at the same time. Notifications have `threadId`. | One process for each turn of each thread. Not tested at the same time. |
| SIGKILL in a turn, after text arrived | The thread resumes. The killed turn is `interrupted` and holds the user message. The partial reply is lost. The context of earlier turns is intact. | Kill after the `agent_message` item and before `turn.completed`: the turn is in the history as `completed` with its message. The client did not get `turn.completed`. |
| SIGKILL in a turn, before text arrived | Not tested. | Kill 1.2 s after `turn.started`: the turn is in the history as `interrupted` with no items. The prompt is lost. The next resume gave the code word. |
| Interrupt and steer | `turn/interrupt` and `turn/steer` exist. Not tested (#10). | No method. The only stop is a kill. |
| Session list | `thread/list`. | None on this route. An app-server call is necessary. |
| Login check with no turn | `account/read`. | None. |
| A crash of the process | All threads of the process stop. Each one resumes. | One turn stops. |
| Threads move between the routes | A thread from `codex exec` resumes through `thread/resume`. | A thread from app-server resumes through `codex exec resume`. Reply: `PLUM-42 ZETA`. |

Summary for #19:

- The long-lived route passed each lifecycle test of this spike on the subscription login.
- The start cost is small on the two routes (below 0.2 s). The time to first text is the time of the model on the two routes. The spike found no clear time difference between them.
- The route with one process for each turn has no text deltas, no turn ID, no approval round trip, no interrupt, and it does not keep the settings of the thread. It adds 0.6 to 1.1 s after each turn.
- The two routes use the same rollout files, so one can be the fallback of the other.

#### Not tested

- Resume of a thread that the interactive CLI made (see "`thread/list`").
- Persistence of a sandbox that is not `read-only`, on the two routes (#12).
- A rate limit, an expired login, `usageLimitExceeded`.
- `turn/interrupt`, `turn/steer`, a second `turn/start` while a turn runs (#10).
- Requests from the server (#12). MCP tool items (#9). Reasoning items. Compaction (#11).
- `excludeTurns`, `thread/turns/list`, `thread/items/list`, pagination of `thread/list`.
- SIGKILL of app-server before the first delta, and SIGTERM.
- Old CLI builds. CLI 0.163.0, which vibe-code tested, is newer than the installed 0.158.0.
- Child processes of a killed app-server. One time, `pgrep` showed three short-lived `zsh -lc` shell-snapshot processes directly after the kills. They ended in 2 s. No `codex` process stayed after the runs. Issue #18 examines this.

## Gemini CLI (ACP)

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #13 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | | | |
| #14 | Bus attach, MCP isolation, protocol card | | | |
| #15 | Turn control: interrupt, steer, model and effort | | | |
| #16 | Context: compaction, context usage | | | |
| #17 | Permissions: request round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | | |
| `list_sessions` | | |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
| `reports_context_usage` | | |
| `permission_requests` | | |

### Differences from the PRD

| PRD section | PRD text | Tested behaviour |
| --- | --- | --- |
| | | |

## All providers

### Subscription route (#32)

| Provider | Signal that the session is on the subscription login | Login state check with no turn | Behaviour with a stray API key | Behaviour when logged out | API-key variables to remove |
| --- | --- | --- | --- | --- | --- |
| Claude Code | The `account` object in the reply to the `initialize` control request: `subscriptionType` is present, `apiProvider` is `"firstParty"`, and `apiKeySource` and `tokenSource` are absent. Available before the first turn. `apiKeySource: "none"` in `system/init` is necessary but not sufficient. | `claude auth status --json`: exit 0 and `authMethod: "claude.ai"` with a `subscriptionType`. Exit 1 and `loggedIn: false` when there is no credential. No network call, about 0.1 s. | The CLI uses the key and not the login. No silent success: a bogus key gives a 401. The signal changes (`apiKeySource`, `tokenSource`, `authMethod`). stderr gets a warning. | One-shot and long-lived: a `result` event with `is_error: true` and `result: "Not logged in · Please run /login"`. One-shot exits with code 1. No browser, no wait. | Confirmed: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`. More from the vendor documentation: see "Variables to remove". |
| Codex | `account/read` on `codex app-server`: `account.type` is `"chatgpt"`, with `planType`. Available before the first turn. `codex exec` has no route signal in its stream. | `account/read` (with `refreshToken: false`), or `codex login status`: exit 0 and `Logged in using ChatGPT` on stderr. Exit 1 and `Not logged in` when there is no credential. | `codex exec` uses `CODEX_API_KEY` and not the login: a bogus key gives a 401. `codex exec` ignores `OPENAI_API_KEY`. `codex app-server` ignores the two variables. | `account/read` returns `account: null`. A turn fails with a 401, `Missing bearer or basic authentication in header`, after about 15 to 25 s of retries. `codex exec` exits with code 1. No browser, no wait. | Confirmed: `CODEX_API_KEY`. Tested and ignored by 0.158.0, remove for safety: `OPENAI_API_KEY`, `OPENAI_BASE_URL`. |
| Gemini CLI | Not tested. The CLI is not installed. Issue #13. | Not tested. | Not tested. | Not tested. | Not tested. |

#### Subscription route details (#32)

Tested on 3 December 2026. macOS 27.2.1 (build 26B131). Claude Code 2.1.335, on a Claude Max login. codex-cli 0.158.0, on a ChatGPT plan login. Rust 1.100.1. Launch environment `native`, from a terminal. The spike is `spikes/route/` (`spike-route`). `spikes/README.md`, "Check the subscription route", gives the commands.

All outputs below are scrubbed. `<email>`, `<org>` and `<id>` replace identity data. The bogus keys are `sk-ant-INVALID-spike-32` and `sk-INVALID-spike-32`. "No credential" is an empty, throwaway `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. The spike did not log out, did not log in, and did not read a credential.

The spike spent 13 successful turns on the two subscriptions (5 Claude Code, 8 Codex) and 16 turns that failed on purpose (a bogus key, no credential, or an endpoint that refuses the connection).

##### Claude Code: the signals

Arguments of each turn: `-p --output-format stream-json --verbose --strict-mcp-config --no-session-persistence --tools "" --model haiku`. The long-lived process model adds `--input-format stream-json`.

Signal 1, before a turn, long-lived process model only. Send `{"type":"control_request","request_id":"1","request":{"subtype":"initialize"}}`. The `control_response` has `response.response.account`:

| Case | `account` |
| --- | --- |
| Subscription login, no key | `{"apiProvider":"firstParty","email":"<email>","organization":"<org>","subscriptionType":"<plan name>"}` |
| `ANTHROPIC_API_KEY` set (environment, or `env` in a settings file) | `{"apiProvider":"firstParty","apiKeySource":"ANTHROPIC_API_KEY","tokenSource":"claude.ai"}` |
| `ANTHROPIC_AUTH_TOKEN` set | `{"apiProvider":"firstParty","tokenSource":"ANTHROPIC_AUTH_TOKEN"}` |
| `CLAUDE_CODE_OAUTH_TOKEN` set | `{"apiProvider":"firstParty","tokenSource":"CLAUDE_CODE_OAUTH_TOKEN"}` |
| `apiKeyHelper` in a settings file | `{"apiProvider":"firstParty","apiKeySource":"apiKeyHelper","tokenSource":"apiKeyHelper"}` |
| `CLAUDE_CODE_USE_BEDROCK=1` (environment, or `env` in a settings file) | `{"apiProvider":"bedrock"}` |
| `CLAUDE_CODE_USE_VERTEX=1` | `{"apiProvider":"vertex"}` |
| No credential | `{"apiProvider":"firstParty","tokenSource":"none"}` |
| No credential, `ANTHROPIC_API_KEY` set | `apiKeySource` is `"ANTHROPIC_API_KEY"` (from `system/init` and `claude auth status`) |
| `ANTHROPIC_BASE_URL` set, subscription login | The same as the subscription login. This signal does not show a changed endpoint. |

The driver rule: the session is on the subscription login only if `subscriptionType` is present, `apiProvider` is `"firstParty"`, and `apiKeySource` and `tokenSource` are absent. The value of `subscriptionType` is a display name here, and `claude auth status` reports a different string for the same login. Test only that the field is present. The app does not need the plan: it needs only the route (subscription login, API key, or no credential). Do not compare the value with a fixed list, and do not store it. This file replaces all plan values with `<plan>`.

Signal 2, at the start of each turn, in the two process models. `system/init` has `apiKeySource` and `served_by_anthropic`:

| Case | `apiKeySource` | `served_by_anthropic` |
| --- | --- | --- |
| Subscription login | `"none"` | `true` |
| `ANTHROPIC_API_KEY` | `"ANTHROPIC_API_KEY"` | `true` |
| `apiKeyHelper` | `"apiKeyHelper"` | `true` |
| `ANTHROPIC_AUTH_TOKEN` | `"none"` | `true` |
| `CLAUDE_CODE_OAUTH_TOKEN` | `"none"` | `true` |
| No credential | `"none"` | `true` |
| `ANTHROPIC_BASE_URL=http://127.0.0.1:9` | `"none"` | `false` |

Thus `apiKeySource: "none"` does not prove the subscription route. A bearer token variable and "no credential" give the same value. This corrects the candidate in PRD 5 (d). `served_by_anthropic: false` is the only tested signal of a changed endpoint.

Signal 3, after a turn. On the subscription login, the stream has one `rate_limit_event` before the `result`:

```json
{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":1796662800,"unifiedWindows":{"seven_day":{"status":"allowed","resetsAt":1796662800,"utilization":0.22}},"overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false}}
```

- On this login the only window is `seven_day`. The vibe-code record has `five_hour` and `seven_day`. A driver must accept any set of windows.
- `resetsAt` is in unix seconds. `utilization` is a fraction from 0 to 1.
- `isUsingOverage` and `overageStatus` show extra-usage billing on the subscription. The app must show `isUsingOverage: true` to the user, because it is billed.
- No turn with a bogus key or with no credential gave a `rate_limit_event`. Its presence on a real API-key turn is not tested, because that needs a real key.
- The `result` event of a subscription turn has `credential_expires_at` (the end of the login, ISO 8601), `modelUsage.<model>.provider: "firstParty"` and `costBasis: "list"`. `total_cost_usd` is not zero on the subscription (0.00067 for one turn). It is not a route signal and it is not a bill.

Recommendation: use signal 1 before the first turn, and check signal 2 (`apiKeySource` is `"none"` and `served_by_anthropic` is `true`) on each turn. The one-process-per-turn model has no `initialize` reply unless it also uses `--input-format stream-json`. In that model, run `claude auth status --json` with the same environment and the same settings before the turn.

##### Claude Code: login state with no turn

`claude auth status --json` prints one JSON object on stdout. It makes no model request. It takes about 0.1 s.

| Case | Exit code | Fields |
| --- | --- | --- |
| Subscription login | 0 | `loggedIn: true`, `authMethod: "claude.ai"`, `apiProvider: "firstParty"`, `subscriptionType: "<plan>"`, `planTier`, `storedClaudeAiLogin: true`, `loginExpiresAt: "<ISO time>"`, `email`, `orgId`, `orgName` |
| `ANTHROPIC_API_KEY` set | 0 | `loggedIn: true`, `authMethod: "api_key"`, `apiKeySource: "ANTHROPIC_API_KEY"`, `loginExpiresAt: null` |
| `ANTHROPIC_AUTH_TOKEN` or `CLAUDE_CODE_OAUTH_TOKEN` set | 0 | `loggedIn: true`, `authMethod: "oauth_token"` |
| `apiKeyHelper` in the user settings | 0 | `loggedIn: true`, `authMethod: "api_key_helper"`, `apiKeySource: "apiKeyHelper"` |
| `CLAUDE_CODE_USE_BEDROCK`, `_VERTEX` or `_FOUNDRY` set | 0 | `loggedIn: true`, `authMethod: "third_party"`, `apiProvider: "bedrock"`, `"vertex"` or `"foundry"` |
| No credential | 1 | `loggedIn: false`, `authMethod: "none"`, `loginExpiresAt: null` |

- `loggedIn: true` does not mean "subscription". A bogus key gives `loggedIn: true`. The driver must read `authMethod`.
- `claude auth status --text` prints `Sign-in ends: between <date> and <date> (<ISO time>)` for a subscription login. With a key set it prints `Auth token: claude.ai · not in use` and `API key: ANTHROPIC_API_KEY`.
- The command accepts no `--settings` flag. It reads the user settings of the configuration directory.
- The status does not check the login with the server. It cannot show a login that the server revoked.

##### Claude Code: a stray key and other route changes

Each row is one turn with the subscription login present.

| Change | Route that the turn took | What the driver sees |
| --- | --- | --- |
| None (harness default: variables removed) | Subscription | `result` with `is_error: false`, exit 0 |
| `ANTHROPIC_API_KEY` (bogus) | API key | `assistant` event with `error: "authentication_failed"`. `result` with `is_error: true`, `api_error_status: 401`, `result: "Invalid API key · Fix external API key"`. Exit 1. |
| `ANTHROPIC_AUTH_TOKEN` (bogus) | Bearer token | `result` with `is_error: true`, `api_error_status: 401`, `result: "Not logged in · Please run /login"`. Exit 1. |
| `CLAUDE_CODE_OAUTH_TOKEN` (bogus) | That token, not the stored login | Two `system/api_retry` events (`error_status: 401`), then `result: "Failed to authenticate. API Error: 401 OAuth access token is invalid."`. Exit 1. |
| `--settings` file with `env.ANTHROPIC_API_KEY` (bogus) | API key | The same as the variable. |
| `--settings` file with `apiKeyHelper` that prints a bogus key | Helper key | `system/api_retry` events with `error_status: 401`, `max_retries: 10`. No `result` in 90 s. The spike killed the process. |
| `ANTHROPIC_BASE_URL=http://127.0.0.1:9` | Subscription login, sent to the other endpoint | `served_by_anthropic: false`. `system/api_retry` events with `error: "unknown"`. No `result` in 25 s. Killed. |
| `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST=1` | No credential | `account` is `{"apiProvider":"firstParty","tokenSource":"none"}`. `result: "Not logged in · Please run /login"`. The variable stops the subscription login. The app must not set it. |
| `--bare`, no key | No credential | `result: "Not logged in · Please run /login"`, exit 1. Bare mode does not read the login. This confirms PRD 6.2. |

- With a key or a helper set, stderr has this line: `⚠ claude.ai connectors are disabled because ANTHROPIC_API_KEY or another auth source is set and takes precedence over your claude.ai login · Unset it to load your organization's connectors`. It is not present for `CLAUDE_CODE_OAUTH_TOKEN`.
- An auth failure has `subtype: "success"` in the `result` event. The driver must read `is_error`, not `subtype`.
- A key in a settings file is not removed when the app removes variables. The app can detect it: the `account` object and `claude auth status` show it. The app can override it with no change to the user's files. Tested in a throwaway configuration directory: `--settings '{"apiKeyHelper":""}'` cancels a user `apiKeyHelper`, and `--setting-sources project,local` ignores the user settings file and keeps the login. The second option also drops all other user settings.
- The variables of a parent Claude Code session (`CLAUDECODE`, `CLAUDE_CODE_CHILD_SESSION`, `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_EXECPATH`, `CLAUDE_CODE_MESSAGING_SOCKET`, `CLAUDE_CODE_MESSAGING_TOKEN`, `CLAUDE_CODE_SESSION_ATTENDED`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_EFFORT`, `CLAUDE_PID`) do not change the route. A turn with them and a turn without them give the same signals.

##### Claude Code: no credential

- One-shot turn: stdout has `system/init` (`apiKeySource: "none"`), an `assistant` event with `error: "authentication_failed"`, and a `result` event with `is_error: true`, `api_error_status: null`, `total_cost_usd: 0`, `result: "Not logged in · Please run /login"`. stderr is empty. Exit code 1. The CLI does not retry. It opens no browser and waits for no input.
- Long-lived process: the reply to `initialize` has `account.tokenSource: "none"`. A turn gives the same `result` event. The process then exits with code 1 when stdin closes.
- The driver maps `is_error: true` with `api_error_status: null` and the text `Not logged in` to "login needed". It maps `api_error_status: 401` with a key source to "the key is not valid".
- The CLI does not tell "never logged in" apart from "logged out". Not tested: a claude.ai account with no paid plan.

##### Claude Code: how a user logs in

From the help text and the vendor documentation. The spike did not run a login.

- The command is `claude auth login` (`--claudeai` is the default, `--console` selects API billing, `--sso`, `--email <email>`). In an interactive session the command is `/login`.
- The flow opens a browser. If the browser does not return to the CLI, the user pastes a code at a prompt in the terminal. Thus the flow needs a browser and can need a TTY.
- The app can start `claude auth login --claudeai` as a child process. It is not tested if the flow completes with no TTY. Until that is tested, the app shows the instruction "Run `claude auth login` in a terminal" and a retry button.
- `claude setup-token` makes a one-year token for `CLAUDE_CODE_OAUTH_TOKEN`. The app must not use it: the app stores no credentials (PRD 2, D3).

##### Claude Code: expired login and rate limits

Not tested. A safe test of an expired login is not possible, because it needs a change to the stored token.

- Advance notice, tested: `loginExpiresAt` in `claude auth status --json` and `credential_expires_at` in each `result` event give the end of the login. The vendor documentation says: "Using Claude Code doesn't extend the login." The user must log in again before that time.
- From the vendor documentation (`code.claude.com/docs/en/authentication`, "After the login expires"): model requests fail with `Login reached its time limit` or `Login expired`, or use another saved credential if one exists. A session that runs unattended "stops making progress". A `claude -p` run with text output prints `Warning: this sign-in` on stderr when the end is less than 10 days away.
- Thus a long-lived session with an expired login gives an error `result` on its next turn. The driver must check the route signal again after a login error, because the CLI can fall back to another saved credential.
- Rate limit at the limit: not tested. The spike did not reach a limit. Below the limit, `rate_limit_event` gives `status`, `rateLimitType`, `resetsAt` and the `utilization` of each window.

##### Codex: the signals

`codex app-server` (JSON-RPC on stdio). After `initialize` and the `initialized` notification:

`account/read` with `{"refreshToken": false}`:

| Case | Result |
| --- | --- |
| ChatGPT login | `{"account":{"type":"chatgpt","email":"<email>","planType":"<plan>"},"requiresOpenaiAuth":true,"workspaceRouting":{"accountRoutingOverride":"NO_CONSTRAINT","backendOrigin":"https://chatgpt.com","chatgptAccountId":"<id>"}}` |
| ChatGPT login, `CODEX_API_KEY` or `OPENAI_API_KEY` or `OPENAI_BASE_URL` in the environment | The same as the ChatGPT login |
| API key stored by `codex login --with-api-key` (a bogus key in `auth.json` of a throwaway `CODEX_HOME`) | `{"account":{"type":"apiKey"},"requiresOpenaiAuth":true,"workspaceRouting":null}` |
| No credential | `{"account":null,"requiresOpenaiAuth":true,"workspaceRouting":null}` |
| No credential, `CODEX_API_KEY` or `OPENAI_API_KEY` in the environment | The same as no credential |
| A custom `model_provider` in the configuration | `{"account":null,"requiresOpenaiAuth":false,"workspaceRouting":null}` |

- The server also sends the notification `account/updated` with `{"authMode":"chatgpt","planType":"<plan>"}` after `initialize` when a ChatGPT login is present. It does not send it when there is no credential.
- The schema of 0.158.0 lists the account types `chatgpt`, `apiKey` and `amazonBedrock`.
- The driver rule: the session is on the subscription login only if `account.type` is `"chatgpt"`. `thread/start` also returns `modelProvider`. The driver must check that it is `"openai"`.

`account/rateLimits/read`:

| Case | Result |
| --- | --- |
| ChatGPT login | `rateLimits.planType: "<plan>"`, `rateLimits.limitId: "codex"`, `primary: {"usedPercent":0,"windowDurationMins":10080,"resetsAt":1796930675}`, `secondary: null`, `rateLimitReachedType: null`, `credits: {"balance":"0","hasCredits":false,"unlimited":false}`. Also `rateLimitsByLimitId`, `rateLimitResetCredits`, `ordinaryUsageAllowed`, `accountId`. |
| Stored API key | Error `-32600`, `chatgpt authentication required to read rate limits` |
| No credential | Error `-32600`, `codex account authentication required to read rate limits` |

- `planType` is confirmed as a signal of the ChatGPT login, because the call fails on the two other routes. `account/read` is the better signal: it gives the account type directly and it needs no network request for the rate limits.
- On this login `primary` is a 7-day window and `secondary` is `null`. The vibe-code record has two windows. A driver must accept one or two windows.
- The server sends `account/rateLimits/updated` with the same shape after each turn.
- `codex exec --json` has no account, plan or route field. A subscription turn gives `thread.started`, `turn.started`, `item.completed` and `turn.completed` with `usage`. stderr is empty. On that route, run `codex login status` before the turn.

##### Codex: login state with no turn

`codex login status` prints one line on stderr and nothing on stdout. It takes about 0.02 s.

| Case | Exit code | stderr |
| --- | --- | --- |
| ChatGPT login (also with `CODEX_API_KEY` or `OPENAI_API_KEY` in the environment) | 0 | `Logged in using ChatGPT` |
| Stored API key | 0 | `Logged in using an API key - sk-INVAL***ke-32` |
| No credential (also with a key variable in the environment) | 1 | `Not logged in` |

`codex login status` does not show that `codex exec` will use `CODEX_API_KEY`. Thus the app must always remove that variable.

##### Codex: a stray key and other route changes

Each row is one turn with the ChatGPT login present.

| Change | `codex exec` | `codex app-server` |
| --- | --- | --- |
| None (harness default: variables removed) | Subscription. `turn.completed`, exit 0. | Subscription. `turn/completed` with `status: "completed"`. |
| `CODEX_API_KEY` (bogus) | API key. About ten `error` events `Reconnecting... n/5 (unexpected status 401 Unauthorized: Incorrect API key provided: sk-INVAL*******e-32. ... auth error code: invalid_api_key)`, then `turn.failed` with the same message. Exit 1 after about 25 s. | Ignored. The turn runs on the subscription. |
| `OPENAI_API_KEY` (bogus) | Ignored. The turn runs on the subscription. | Ignored. The turn runs on the subscription. |
| `OPENAI_BASE_URL=http://127.0.0.1:9/v1` | Ignored. The turn runs on the subscription. | `account/read` is not changed. No turn tested. |
| `-c model_provider="spike"` with a provider that has `env_key` | Not the subscription. `error` and `turn.failed` with `Missing environment variable: \`SPIKE_KEY_INVALID\`.`. Exit 1. | `account/read` returns `account: null`, `requiresOpenaiAuth: false`. No turn tested. |

- This corrects vibe-code and PRD 5 (c): Codex 0.158.0 does not read `OPENAI_API_KEY` from the environment for a turn. Only `codex exec` reads `CODEX_API_KEY`.
- No silent switch to a working key was seen, but the test used a bogus key. With a real `CODEX_API_KEY`, a `codex exec` turn bills the key and the stream shows no difference. That is the reason to remove the variable.
- A model provider in the user's `config.toml` changes the route. The app can detect it with `account/read` (`requiresOpenaiAuth: false`) and with `modelProvider` in the `thread/start` result. The app can override it with `-c model_provider="openai"` and no change to the user's files. The override is not tested against a user file that sets another provider.
- A stored API key (`auth.json` from `codex login --with-api-key`) is a login state, not a stray key. `account/read` shows it as `type: "apiKey"`.

##### Codex: no credential

- `codex exec --json`: `thread.started` and `turn.started`, then about ten `error` events `Reconnecting... n/5 (unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: ...)`, then `{"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses, ..."}}`. stderr has `ERROR codex_api::endpoint::responses_websocket: failed to connect to websocket: HTTP error: 401 Unauthorized` lines. Exit code 1 after about 25 s. It opens no browser and waits for no input.
- `codex app-server`: `account/read` returns `account: null`. `thread/start` and `turn/start` succeed. Then `error` notifications arrive with `willRetry: true` and `codexErrorInfo: {"responseStreamDisconnected":{"httpStatusCode":401}}`. The last one has `willRetry: false` and `codexErrorInfo: {"httpConnectionFailed":{"httpStatusCode":401}}`. `turn/completed` has `turn.status: "failed"` and the same error. It takes about 15 s. The process stays alive.
- The reply `-32000 'not logged in'` in the vibe-code test stub is not a real reply. The real replies are above.
- The driver must not start a turn in this state. It reads `account: null` first and reports "login needed". A turn costs 15 to 25 s of retries.
- The CLI does not tell "never logged in" apart from "logged out". A ChatGPT account with no paid plan is a login with `planType: "free"` (from the schema, not tested).

##### Codex: how a user logs in

From the help text, the schema and the vendor documentation (`developers.openai.com/codex/auth`). The spike did not run a login.

- The command is `codex login`. It opens a browser and listens on localhost for the return. `codex login --device-auth` prints a code and a URL, for a machine with no browser.
- `codex app-server` has the method `account/login/start`. With `{"type":"chatgpt"}` it returns `authUrl` and `loginId`. With `{"type":"chatgptDeviceCode"}` it returns `verificationUrl` and `userCode`. The notification `account/login/completed` gives `success` and `error`. `account/login/cancel` stops the flow.
- Thus the app can start the Codex login for the user: it calls `account/login/start`, opens `authUrl` in the browser, and waits for `account/login/completed`. Codex stores the credential. The app stores nothing. This is from the schema and is not tested.

##### Codex: expired login and rate limits

Not tested, for the same reason as Claude Code.

- From the vendor documentation: "Codex refreshes tokens automatically during use before they expire", and active sessions "usually continue without requiring another browser login".
- From the schema of 0.158.0: the `error` notification has `codexErrorInfo` with the value `unauthorized`, and with `usageLimitExceeded` and `rateLimitExceeded` for the limits. `account/updated` reports a change of `authMode`. A notification type `AuthRecovery` exists with `message`, `provider`, `threadId` and `turnId`. None of these was seen in a test.
- `account/read` with `refreshToken: true` asks for a token refresh. The spike did not use it.
- Rate limit at the limit: not tested. Below the limit, `account/rateLimits/read` and `account/rateLimits/updated` give `usedPercent`, `windowDurationMins` and `resetsAt` (unix seconds) for each window, and `rateLimitReachedType` is `null`. `codex exec` has no rate-limit field.

##### Credential states (owner requirement)

Claude Code:

| State | How the driver detects it | What the app tells the user |
| --- | --- | --- |
| Logged in to a subscription | `claude auth status --json`: exit 0, `authMethod: "claude.ai"`, `subscriptionType` present. Then `initialize`: `account.subscriptionType` present, no `apiKeySource`, no `tokenSource`. | The route is the subscription. The plan value is not needed. |
| Login needed | `claude auth status --json`: exit 1, `loggedIn: false`, with the key variables removed. Or a `result` with `is_error: true` and `Not logged in`, `Login expired` or `Login reached its time limit`. | "Claude Code needs a login. Run `claude auth login` in a terminal, then retry." Do not start a turn. |
| No subscription login, API key present | Status with the variables removed: `loggedIn: false`. Status with the user's environment: `authMethod: "api_key"`, `"api_key_helper"`, `"oauth_token"` or `"third_party"`. | No error. The agent runs on the key. The app keeps the key variables of that provider for this agent and shows the route as API key. The owner confirmed this rule on 2026-12-03. |
| No subscription login, no API key | The two status calls give `loggedIn: false`. | An error: "Claude Code has no login and no API key. Run `claude auth login`." |

Codex:

| State | How the driver detects it | What the app tells the user |
| --- | --- | --- |
| Logged in to a subscription | `account/read`: `account.type: "chatgpt"`. Or `codex login status`: exit 0, `Logged in using ChatGPT`. | The route is the subscription. The plan value is not needed. |
| Login needed | `account/read`: `account: null` with `requiresOpenaiAuth: true`. Or `codex login status`: exit 1. Or a turn error with `httpStatusCode: 401`. | "Codex needs a login. Run `codex login` in a terminal, then retry." Or the app starts `account/login/start`. Do not start a turn. |
| No subscription login, API key present | `account/read`: `account.type: "apiKey"` (a stored key). Or `account: null` and `CODEX_API_KEY` is in the user's environment (`codex exec` only). | No error. The agent runs on the key. The app keeps the key variables of that provider for this agent and shows the route as API key. The owner confirmed this rule on 2026-12-03. |
| No subscription login, no API key | `account: null` and no `CODEX_API_KEY` in the user's environment. | An error: "Codex has no login and no API key. Run `codex login`." |

Neither CLI tells "never logged in" apart from "logged out", and no test covers "login expired" or "no subscription". The app treats all of them as "login needed".

For a login that expires while a room runs: the driver maps the login errors above to "login needed", stops the turn queue of that member, and shows the instruction. It checks the state again with the no-turn check when the user retries.

##### Variables to remove

The app removes these variables from each agent process. The one exception is the state "No subscription login, API key present" in "Credential states": the app then keeps the variables of that provider.

| Variable | Provider | Status | Reason |
| --- | --- | --- | --- |
| `ANTHROPIC_API_KEY` | Claude Code | Confirmed | Replaces the login. |
| `ANTHROPIC_AUTH_TOKEN` | Claude Code | Confirmed | Replaces the login. `apiKeySource` stays `"none"`. |
| `CLAUDE_CODE_OAUTH_TOKEN` | Claude Code | Confirmed | Replaces the stored login with another token. |
| `CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY` | Claude Code | Confirmed with no turn (`apiProvider` changes) | Selects a cloud provider. |
| `ANTHROPIC_BASE_URL` | Claude Code | Confirmed (`served_by_anthropic: false`) | Sends the requests, with the login, to another endpoint. |
| `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` | Claude Code | Confirmed | Stops the subscription login. |
| `CLAUDE_CODE_USE_MANTLE`, `CLAUDE_CODE_USE_ANTHROPIC_AWS`, `CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD` | Claude Code | From the vendor documentation, not tested | Selects a cloud provider. |
| `ANTHROPIC_PROFILE`, `ANTHROPIC_FEDERATION_RULE_ID`, `ANTHROPIC_ORGANIZATION_ID` | Claude Code | From the vendor documentation, not tested | A profile or federation credential ranks above the subscription login. |
| `ANTHROPIC_CUSTOM_HEADERS` | Claude Code | From the vendor documentation, not tested | Can set an `Authorization` header. |
| `CLAUDE_CODE_OAUTH_REFRESH_TOKEN`, `CLAUDE_CODE_OAUTH_SCOPES` | Claude Code | From the vendor documentation, not tested | Used by `claude auth login`. |
| `CLAUDE_CODE_SIMPLE` | Claude Code | From the vendor documentation, not tested | Equal to `--bare`: the login is not read. |
| `ANTHROPIC_BEDROCK_BASE_URL`, `ANTHROPIC_VERTEX_BASE_URL`, `ANTHROPIC_FOUNDRY_BASE_URL`, `ANTHROPIC_FOUNDRY_API_KEY`, `ANTHROPIC_FOUNDRY_AUTH_TOKEN`, `ANTHROPIC_AWS_API_KEY`, `AWS_BEARER_TOKEN_BEDROCK` | Claude Code | From the vendor documentation, not tested | Have an effect only after a provider selector. Removal is optional when the selectors are removed. |
| `CODEX_API_KEY` | Codex | Confirmed for `codex exec`. Ignored by `codex app-server`. | Replaces the login on `codex exec`. |
| `OPENAI_API_KEY` | Codex | Tested: ignored by 0.158.0 on the two routes | Remove for safety. Another version can read it. |
| `OPENAI_BASE_URL` | Codex | Tested: ignored by `codex exec` 0.158.0 | Remove for safety. |
| `CODEX_HOME`, `CLAUDE_CONFIG_DIR` | Both | Do not remove | They select the user's login. The app passes them on and shows the login state of that directory. |

Variable removal is not sufficient. A settings file can also change the route: `apiKeyHelper` or `env` in a Claude Code settings file, and `model_provider`, `model_providers` or a profile in the Codex `config.toml`. The positive route check finds these. This is the reason that each driver does the check before the first turn.

The harness default (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CODEX_API_KEY` and `OPENAI_API_KEY` removed) gives the subscription route for the two CLIs on this machine. After this spike, the harness list in `spikes/harness/src/env.rs` got the other variables that this table marks as tested.

##### macOS: where the login is

- Claude Code keeps the login in the macOS Keychain. A generic password item with the service `Claude Code-credentials` exists. `~/.claude/.credentials.json` does not exist. The vendor documentation says that the file is the fallback when the Keychain refuses the write.
- `CLAUDE_CONFIG_DIR` isolates the login on macOS. With an empty directory, `claude auth status` reports `loggedIn: false`, although the Keychain item of the default directory exists. The vendor documentation says that Claude Code "keys the macOS Keychain entry to that directory". Thus the spike could test "no credential" with no change to the real login. Thus also, the vibe-code method (copy `.credentials.json` into a throwaway directory) does not work on macOS.
- Codex keeps the login in the file `~/.codex/auth.json`. No Keychain item with the service `Codex Auth` exists. The vendor documentation says that `cli_auth_credentials_store` can move it to the OS credential store (`file`, `keyring`, `auto`, `ephemeral`).
- `CODEX_HOME` isolates the login. With an empty directory, `codex login status` reports `Not logged in`.
- All tests ran from a terminal. A child of a Finder-launched app is issue #33.

##### Several agents on one login

Two `claude -p` turns and two `codex exec` turns ran at the same time on the two logins. All four ended with success. The spike itself ran inside a Claude Code session on the same login. Thus several processes can share one login, for each CLI. All processes share the rate-limit windows of the account (PRD 14).

##### Differences from the PRD and from vibe-code

| Source | Text | Tested behaviour |
| --- | --- | --- |
| PRD 5 (d) | `apiKeySource` in the init event is the candidate signal for Claude Code. | `apiKeySource` is `"none"` also for `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN` and no credential. Use the `account` object of `initialize`, or `claude auth status --json`. |
| PRD 5 (d) | The windows of `rate_limit_event` are `five_hour` and `seven_day`. | This login has only `seven_day`. |
| PRD 5 (c), PRD 2 (D3) | "The CLIs prefer a key to a login when one is set." | True for Claude Code. For Codex 0.158.0, true only for `CODEX_API_KEY` on `codex exec`. `OPENAI_API_KEY` is ignored. `codex app-server` ignores the two variables. |
| PRD 5, rules | The list of variables to remove has four names. | Claude Code needs more names. See "Variables to remove". |
| vibe-code, Claude Code | "No login probe exists." | `claude auth status --json` exists in 2.1.335. |
| vibe-code, Claude Code | A throwaway `CLAUDE_CONFIG_DIR` keeps the login if `.credentials.json` is copied. | Not on macOS. The login is in the Keychain, keyed to the directory. |
| vibe-code, Codex | The code "calls no account or auth-status method". | `account/read` exists and is the route signal. `account/login/start` can start a login. |
| vibe-code, Codex | A test stub replies `-32000 'not logged in'`. | The real replies are `account: null` and error `-32600`. |

##### Not tested

- Gemini CLI: all items. The CLI is not installed. Issue #13.
- Expired login, for the two CLIs. A safe test is not possible. The documented behaviour is above.
- A long-lived session whose login expires in the middle.
- A rate limit at the limit, for the two CLIs.
- A turn with a real API key. Thus the value of `rate_limit_event`, `modelUsage` and `total_cost_usd` on a working API-key route is not known.
- A login flow. No `login`, `logout` or `setup-token` command was run. It is not tested if `claude auth login` completes with no TTY, or if `account/login/start` works.
- A claude.ai account or a ChatGPT account with no paid plan ("no subscription").
- A turn with `CLAUDE_CODE_USE_BEDROCK`, `_VERTEX` or `_FOUNDRY`. A turn could use real cloud credentials of the user. Only the no-turn checks ran.
- The variables marked "from the vendor documentation" in "Variables to remove".
- A Codex `config.toml` file with another model provider. Only the `-c` override ran.
- A Codex login in the OS credential store (`cli_auth_credentials_store = "keyring"`).
- Extra-usage (overage) billing on the Claude subscription. `isUsingOverage` was always `false`.
- A child of a Finder-launched app (issue #33).

### Process cleanup on macOS (#18)

| Question | Result |
| --- | --- |
| Mechanism that kills each agent when the core exits or crashes | |
| Do the children of an agent (tool processes, MCP servers) die with it | |
| Startup sweep and process identity check | |

### Agent CLIs from a Finder-launched app (#33)

| Question | Result |
| --- | --- |
| Does the child get the user's `PATH` | |
| Does the login-shell environment probe work | |
| Can the child read a login in the macOS Keychain | |
| macOS permission prompts | |

### Driver process model (#19)

| Provider | Decision | Reason |
| --- | --- | --- |
| Claude Code | | |
| Codex | | |
