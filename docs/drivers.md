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
| Codex version | |
| Gemini CLI version | |

## Claude Code

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #3 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | Done. The long-lived process and the process per turn both work on the subscription login. See "Session lifecycle (#3)". | 2.1.335 | 3 Dec 2026 |
| #4 | Bus attach, MCP isolation, protocol card | | | |
| #5 | Turn control: interrupt, steer, model and effort | | | |
| #6 | Context: compaction, context usage | | | |
| #7 | Permissions: request round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | `true` (#3) | `--resume <session-id>` gave the earlier context in both process models, after an idle SIGKILL, after a SIGKILL in the middle of a turn, and from a different working directory. |
| `list_sessions` | `true` (#3). The driver must do the scan itself. | The CLI has no headless list command that this spike found. A scan of `~/.claude/projects/<directory name>/*.jsonl` gave the first prompt, the working directory and the last-active time for 12 sessions. |
| `steer` | | |
| `compact` | | |
| `set_model_live` | | |
| `effort_levels` | | |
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

- `claude auth status` printed JSON with `"loggedIn": false, "authMethod": "none"` and exit code 0. With the real configuration it printed `"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "subscriptionType": "max"`. This command spends no turn.
- A turn gave `system/init` (with `"apiKeySource":"none"`), an `assistant` event with the text `Not logged in · Please run /login`, and a `result` with `"is_error":true`, `"subtype":"success"`, `"terminal_reason":"api_error"`. The exit code was 1. The transcript of that turn went to the empty directory, not to the real configuration.

#### Evidence of the route

Each good turn had these values:

- `system/init`: `"apiKeySource":"none"`.
- `rate_limit_event`: `{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796662800,"rateLimitType":"seven_day","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"seven_day":{"resetsAt":1796662800,"status":"allowed","utilization":0.22}}}}`. Only the `seven_day` window showed. vibe-code recorded `five_hour` and `seven_day`.
- `result.modelUsage.<model>`: `"provider":"firstParty","costBasis":"list"`.
- `claude auth status`: `"authMethod": "claude.ai"`, `"subscriptionType": "max"`.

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

## Codex

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #8 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | | | |
| #9 | Bus attach, MCP isolation, protocol card | | | |
| #10 | Turn control: interrupt, steer, model and effort | | | |
| #11 | Context: compaction, context usage | | | |
| #12 | Permissions: approval round trip, presets | | | |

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
| Claude Code | | | | | `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` (from vibe-code, to confirm) |
| Codex | | | | | `CODEX_API_KEY`, `OPENAI_API_KEY` (from vibe-code, to confirm) |
| Gemini CLI | | | | | |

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
