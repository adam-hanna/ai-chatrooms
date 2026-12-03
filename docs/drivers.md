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

## Codex

| Issue | Subject | Result | CLI version | Date |
| --- | --- | --- | --- | --- |
| #8 | Session lifecycle: start, two turns, streamed text, kill and resume, list sessions | Pass on `codex app-server`. All steps work on the subscription login. See "Session lifecycle (#8)". Not tested: resume of a thread from the interactive CLI, persistence of a sandbox that is not the default. | codex-cli 0.158.0 | 2026-12-03 |
| #9 | Bus attach, MCP isolation, protocol card | Pass. A thread gets its own MCP server through `config` on `thread/start`, over Streamable HTTP. The card goes in `developerInstructions`. Codex has no strict MCP flag: isolation is `enabled=false` for each configured server plus `features.apps=false` on app-server, and `--ignore-user-config --disable apps` on `codex exec`. The driver must send the `config` and the card again on each resume. See "Bus attach, MCP isolation and protocol card (#9)". Not tested: a user-level marker server together with a real model turn. | codex-cli 0.158.0 | 2026-12-03 |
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
| 6.2 Bus tools | "Codex MCP server config. Per-thread override *verify*." | A thread override exists: `config: {"mcp_servers": {"<name>": {"url": "http://127.0.0.1:<port>/mcp/<token>"}}}` on `thread/start`. Two threads on one process had different URLs. The override is not stored in the thread: `thread/resume` with no `config` gives a thread with no bus. Send the `config` again on each `thread/resume`. (#9) |
| 6.2 Bus tools, PRD 9 | The stdio proxy is for an agent that accepts only stdio MCP servers. | Codex accepts Streamable HTTP on loopback. The proxy is not necessary on app-server. On `codex exec`, an HTTP entry puts the URL and its token in the process arguments. There, a stdio proxy that reads the URL from a variable (`env_vars`) keeps the token out of the arguments. (#9) |
| 6.2 Bus tools | No text about approvals for the bus tools. | A call to an MCP tool needs an approval. With `approvalPolicy: "on-request"` the server sends `mcpServer/elicitation/request` for each call. With `"never"` the call fails. `"default_tools_approval_mode": "approve"` in the bus entry lets the bus tools run with no request. (#9) |
| 6.2 Protocol card | "First turn, or thread instructions. *verify*" | Thread instructions exist: `developerInstructions` on `thread/start`. The card stays in effect after `thread/resume`. After a compaction, Codex writes the card again only if the process got it on `thread/start` or on `thread/resume`. Send the card again on each `thread/resume`. A new card on `thread/resume` has an effect only after the next compaction. (#9) |
| 8.2, step 3 | "Where the driver can append to the system prompt, the card goes there instead and survives compaction." | True for Codex with the condition above. PRD 4 (compaction flow) says that the supervisor sends the card again after a compaction. For Codex that is not necessary when the driver keeps the rule. (#9) |
| 6.2 and 12, MCP isolation | An agent reaches the bus MCP server and no other. Claude Code has `--strict-mcp-config`. | Codex has no flag that does this, and no setting empties the `mcp_servers` table. A thread `config` and `-c 'mcp_servers={}'` merge with the user's servers. app-server: read the names with `config/read {cwd}`, then send `{"enabled": false}` for each name and `"features.apps": false`. `codex exec`: `--ignore-user-config --disable apps`. `codex app-server` does not accept `--ignore-user-config`. (#9) |
| 6.2 and 12, MCP isolation | The user's own MCP servers are the servers of the configuration file. | A ChatGPT login also gives each thread the built-in server `codex_apps` with the connectors of the account (221 tools on this login). It is not in `mcp_servers`. `"features.apps": false` stops it. (#9) |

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

### Bus attach, MCP isolation and protocol card (#9)

Tested on 3 December 2026 with codex-cli 0.158.0 on macOS, on the subscription login (ChatGPT plan). The spike binary is `spike-codex-9` (`spikes/codex/src/bin/spike-codex-9.rs`). `spikes/README.md`, "Run the Codex bus attach spike (#9)", gives the commands. The raw logs are in `spikes/logs/` (not in git). Scrubbed recordings are in `spikes/fixtures/codex-0.158.0/` (see `SPIKE-9.md` in that directory).

The spike spent 16 real turns and 3 compactions, all on one model that is not the default, with effort `low`. It hit no rate limit. One more turn failed before a model request (see "Not tested").

The sources are, in this order: the tested behaviour, the schema that the CLI prints (`codex app-server generate-ts`), and the vendor pages for the app-server (all 172,679 characters) and for MCP. `developers.openai.com/codex/app-server` and `developers.openai.com/codex/mcp` now redirect to `learn.chatgpt.com/docs/app-server` and `learn.chatgpt.com/docs/extend/mcp`.

The test MCP server (`mcp-test-server`) stands in for the bus MCP server. Its name in each configuration is `bus`. PRD 9 names the real server `room`.

#### Summary

| Question of the issue | Tested answer |
| --- | --- |
| Where can an MCP server be set | Three places work: the `config` parameter of `thread/start` and `thread/resume` (for one thread), `-c mcp_servers.<name>...` when the process starts (`codex app-server` and `codex exec`), and the configuration files. |
| Is the answer per thread | Yes. Two threads on one `codex app-server` process had different URLs. Each `whoami` returned its own label. One process per member is not necessary. |
| Streamable HTTP on loopback | Accepted. `{"url": "http://127.0.0.1:<port>/mcp/<token>"}` is sufficient. A stdio server also works. |
| Tool names | The agent sees `mcp__<server>__<tool>`: `mcp__bus__echo`. The stream gives `server` and `tool` as two members. |
| Approval for an MCP tool | With `approvalPolicy: "on-request"`, each call causes the request `mcpServer/elicitation/request`. With `approvalPolicy: "never"`, the call fails. `default_tools_approval_mode = "approve"` in the server entry lets the calls run with no request, with the two policies. |
| The user's own MCP servers | They load in each thread and in each `codex exec` process, also after a resume. A thread configuration merges with them and cannot replace them. The built-in server `codex_apps` (the ChatGPT connectors of the account, 221 tools on this login) also loads. |
| Thread instructions | `developerInstructions` on `thread/start` works as the protocol card. It stays in effect after `thread/resume`. After a compaction it stays only if the process knows it: send it again on each `thread/resume`. |
| Transport for the bus (PRD 9) | HTTP, on the two routes. The stdio proxy is not necessary for Codex. |

#### How to attach the bus to one thread (`codex app-server`)

Start `codex app-server` with no MCP argument. Then:

```json
{"id":2,"method":"config/read","params":{"cwd":"/abs/workdir"}}
{"id":3,"method":"thread/start","params":{"cwd":"/abs/workdir","sandbox":"read-only","approvalPolicy":"on-request","config":{"features.apps":false,"mcp_servers":{"bus":{"url":"http://127.0.0.1:54810/mcp/<token>","required":true,"default_tools_approval_mode":"approve"},"<each name from config/read>":{"enabled":false}}}}}
```

- `config` is a map of configuration keys. A nested object (`{"mcp_servers":{"bus":{...}}}`) and a dotted key (`{"mcp_servers.bus":{...}}`) gave the same result.
- After `thread/start`, the server sends `mcpServer/startupStatus/updated {threadId, name, status, error, failureReason}` for each server that it starts: `"starting"`, then `"ready"` or `"failed"`. With the configuration above, the only name was `bus`.
- `mcpServerStatus/list {threadId, detail: "toolsAndAuthOnly"}` returned `{"name":"bus","runtimeStatus":"connected","httpOrigin":"http://127.0.0.1:54810","serverInfo":{"name":"room-test",...},"tools":{"echo":{...},"whoami":{...},"slow":{...}},"authStatus":"unsupported",...}`. `httpOrigin` does not hold the path, so it does not hold the token. A disabled server is in the list with `runtimeStatus: "disabled"` and no tools.
- `mcpServer/tool/call {threadId, server, tool, arguments}` lets the client call a tool on the server of a thread with no turn and with no login. Result: `{"content":[{"type":"text","text":"alpha"}],"isError":false}`. The driver can use it as a health check of the bus connection.
- `"required": true` makes `thread/start` fail when the bus does not start: `-32603 error creating thread: Fatal error: Failed to initialize session: required MCP servers failed to initialize: bus: ...`. Without it, the thread starts and the status is `"failed"`.
- That error message contains the full URL of the server, and thus the member token. The driver must remove the token from each Codex error message before it logs or shows the message.
- The user's `~/.codex/config.toml` was the same before and after each run (length, modification time and a hash of the content). The spike never calls `config/value/write` or `config/batchWrite`. Those methods write the user's file.
- The thread configuration stays through `config/mcpServer/reload`: after the call, the thread had `bus=connected`, the two marker servers were `disabled`, and no marker started.

Other attach forms that work (all tested with `mcpServer/tool/call whoami`, no turn, unless the text says otherwise):

| Form | Result |
| --- | --- |
| `-c mcp_servers.bus.url="<url>"` when `codex app-server` starts | Works. All threads of the process get the same URL, and the URL is in the arguments of the process. |
| Thread `config` with a stdio server: `{"command":"<bin>","args":["proxy","<url>"]}` | Works. The URL is in the arguments of the proxy process. |
| Stdio server with the URL in a variable of the Codex process, `"env_vars":["SPIKE9_BUS_URL"]` | Works, also in a real turn. Without `env_vars` the server fails to start: Codex does not pass its environment to a stdio MCP server. |

#### Two threads with different URLs

One `codex app-server` process, two `thread/start` calls with different `mcp_servers.bus.url` values (labels `alpha` and `beta`), then two `turn/start` requests one directly after the other.

- `mcpServer/tool/call whoami` returned `alpha` for thread A and `beta` for thread B.
- Each agent called `whoami` in its turn. The replies were `alpha` and `beta`. The call log of the test server has one `whoami` for each label from the client calls and one for each label from the turns.
- Thus the MCP connection belongs to the thread, and one process can serve all members.

#### The tool call on the stream

app-server, from `fixtures/codex-0.158.0/app-server-mcp-approval/stdout.jsonl`:

```json
{"method":"item/started","params":{"item":{"type":"mcpToolCall","id":"exec-f7600bdb-4441-48fc-acb1-5854279b79b0","server":"bus","tool":"echo","status":"inProgress","arguments":{"text":"spike9-ping"},"appContext":null,"mcpAppUi":null,"pluginId":null,"readOnlyHint":null,"result":null,"error":null,"durationMs":null},"threadId":"...","turnId":"...","startedAtMs":1796335929741},"emittedAtMs":1796335929741}
{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"exec-f7600bdb-4441-48fc-acb1-5854279b79b0","server":"bus","tool":"echo","status":"completed","arguments":{"text":"spike9-ping"},"appContext":null,"mcpAppUi":null,"pluginId":null,"readOnlyHint":null,"result":{"content":[{"type":"text","text":"spike9-ping"}],"structuredContent":null,"_meta":null},"error":null,"durationMs":2},"threadId":"...","turnId":"...","completedAtMs":1796335929746},"emittedAtMs":1796335929747}
```

A call that Codex refuses has `"status":"failed"`, `"result":null` and `"error":{"message":"MCP tool call requires approval, but approval policy is never"}`.

`codex exec --json`, from `fixtures/codex-0.158.0/exec-mcp-tool/stdout.jsonl`:

```json
{"type":"item.started","item":{"id":"item_0","type":"mcp_tool_call","server":"bus","tool":"echo","arguments":{"text":"spike9-ping"},"result":null,"error":null,"status":"in_progress"}}
{"type":"item.completed","item":{"id":"item_0","type":"mcp_tool_call","server":"bus","tool":"echo","arguments":{"text":"spike9-ping"},"result":{"content":[{"type":"text","text":"spike9-ping"}],"structured_content":null},"error":null,"status":"completed"}}
```

Mapping to `DriverEvent` (PRD 6.1). `spikes/codex/src/bin/spike9/map.rs` has this mapping, and its unit tests read the fixtures.

| Observed | `DriverEvent` |
| --- | --- |
| `item/started` with `item.type: "mcpToolCall"` (exec: `item.started`, `mcp_tool_call`) | `ToolCall { id: item.id, name: "mcp__<server>__<tool>", input: item.arguments }` |
| `item/completed` with `item.type: "mcpToolCall"` (exec: `item.completed`, `mcp_tool_call`) | `ToolResult { id: item.id, ok, summary }`. `ok` is `status == "completed"` and `error == null`. `summary` is the `text` of `result.content`, or `error.message`. |
| `item/mcpToolCall/progress` | Not seen. The test tools send no progress. |

- The name `mcp__bus__echo` comes from the rollout file: the agent called `tools.mcp__bus__echo({text:"spike9-ping"})`. The tool list that the agent got has `"name":"mcp__bus__echo"`.
- On the tested model, the agent calls an MCP tool through a script in a built-in tool named `exec` ("code mode"). The rollout has `custom_tool_call` items with the name `exec`. The stream still gives one `mcpToolCall` item for each MCP call, and no item for the script. Thus the item ID starts with `exec-`.
- The spike did not test if another model calls the tool directly, and if the stream is then the same.
- The call log of the test server is the proof of the call: `{"label":"alpha","tool":"echo","arguments":{"text":"spike9-ping"}}`.

#### Approval of MCP tool calls

The test tools have no `readOnlyHint` annotation.

| `approvalPolicy` | `default_tools_approval_mode` of the server | Result (one real turn each) |
| --- | --- | --- |
| `on-request` (the default here) | not set | The server sends a request. After the client accepts, the tool runs. |
| `on-request` | `"approve"` | No request. The tool runs. |
| `never` | not set | No request. The call fails: `MCP tool call requires approval, but approval policy is never`. The agent gave this text as its reply. |
| `never` | `"approve"` | No request. The tool runs. Tested on app-server (2 turns) and on `codex exec` (2 turns). |

The request and the answer that the spike sent:

```json
{"method":"mcpServer/elicitation/request","id":0,"params":{"threadId":"...","turnId":"...","serverName":"bus","mode":"form","_meta":{"codex_approval_kind":"mcp_tool_call","persist":["session","always"],"tool_description":"Return the given text unchanged.","tool_params":{"text":"spike9-ping"},"tool_params_display":[{"name":"text","value":"spike9-ping","display_name":"text"}]},"message":"Allow the bus MCP server to run tool \"echo\"?","requestedSchema":{"type":"object","properties":{}}}}
{"id":0,"result":{"action":"accept","content":null,"_meta":null}}
{"method":"serverRequest/resolved","params":{"threadId":"...","requestId":0}}
```

- This is the first request from the server that a spike saw. Its `id` starts at 0 and is in a different number space from the IDs of the client.
- The order on the stream: `item/started` of the `mcpToolCall` item, `thread/status/changed` with `activeFlags: ["waitingOnApproval"]`, the request, `serverRequest/resolved`, `thread/status/changed` with `activeFlags: []`, then `item/completed`.
- The vendor page lists the modes `auto`, `prompt`, `writes` and `approve` for `default_tools_approval_mode`, and `tools.<tool>.approval_mode` for one tool. Only `approve` and "not set" were tested.
- The answers `decline` and `cancel`, and the `persist` choices, are not tested. Issue #12 owns the approval round trip.
- Result for the driver: put `"default_tools_approval_mode": "approve"` in the bus entry. The bus tools then run with each approval policy, and the approval policy for shell commands and file changes stays as the permission preset sets it.

#### MCP isolation

Codex has no equivalent of `--strict-mcp-config`. No tested option empties the `mcp_servers` table. The mechanism is a set of settings, and it differs between the two routes.

What loads with no mechanism (control runs):

| Source | Loads in a thread | Evidence |
| --- | --- | --- |
| `[mcp_servers.<name>]` in the user's `config.toml` | Yes | Marker server `marker_user` started (throwaway `CODEX_HOME`). |
| `[mcp_servers.<name>]` in `.codex/config.toml` of a trusted project | Yes | Marker server `marker_project` started (throwaway `CODEX_HOME`, and with the real login). An untrusted project gives a `configWarning` notification and its servers do not load. |
| `codex_apps`, a server of the CLI itself for the ChatGPT connectors of the account | Yes, when a ChatGPT login is present | With the real login: `mcpServer/startupStatus/updated {name:"codex_apps", status:"ready"}` and `mcpServerStatus/list` gave `{"name":"codex_apps","runtimeStatus":"connected","httpOrigin":"https://chatgpt.com","authStatus":"bearerToken"}` with 221 tools. It is not in `mcp_servers`. With no login it did not start. |

The marker test. The spike makes a throwaway `CODEX_HOME` with no login. Its `config.toml` has the server `marker_user` and trusts a throwaway project. The project has `.codex/config.toml` with the server `marker_project`. Each marker server is `/bin/sh -c "echo started >> <file>; exec mcp-test-server proxy <url>"`, so it writes a file when Codex starts it. MCP servers start at `thread/start`, before a turn, and they start with no login. Thus this test spends no turn. On `codex exec`, the process starts the servers and then fails with HTTP 401, and the spike kills it after 6 s.

Each candidate on `codex app-server` (`spike-codex-9 matrix`):

| Candidate | Marker servers that started | Bus |
| --- | --- | --- |
| Control: no mechanism | `marker_user`, `marker_project` | not configured |
| `-c mcp_servers.<name>.enabled=false` for each name, when the process starts | none | not configured |
| `-c 'mcp_servers={}'` when the process starts | both | not configured |
| `thread/start` `config: {"mcp_servers": {}}` | both | not configured |
| `thread/start` `config: {"mcp_servers": {"bus": {...}}}` (nested or dotted) | both. The thread configuration merges with the other layers. It does not replace them. | `whoami` gave `alpha` |
| `thread/start` `config` with the bus and `{"enabled": false}` for each name | none | `whoami` gave `alpha` |
| `-c mcp_servers.bus.url=...` and `-c mcp_servers.<name>.enabled=false` when the process starts | none | `whoami` gave `alpha` |
| `--ignore-user-config` | Not possible. `codex app-server` refuses the flag: `error: unexpected argument '--ignore-user-config' found`, exit code 2. | |
| `thread/resume {threadId}` on a new process, with no `config` | both. The MCP part of the thread configuration is not stored in the thread. | not configured |
| `thread/resume {threadId, config}` with the same `config` | none | `ready` |
| `mcpServerStatus/list` with no thread | both. This call starts each configured server. | |

Each candidate on `codex exec` (same marker test):

| Candidate | Marker servers that started |
| --- | --- |
| Control: no mechanism | `marker_user`, `marker_project` |
| `--ignore-user-config` | none |
| `-c 'mcp_servers={}'` | both |
| `-c mcp_servers.<name>.enabled=false` for each name | none |
| `codex exec resume <id>` with no mechanism | both |
| `codex exec resume <id> --ignore-user-config` | none |
| `codex exec resume <id>` with `-c mcp_servers.<name>.enabled=false` for each name | none |

- This confirms the vibe-code notes for 0.158.0: `-c 'mcp_servers={}'` merges, and `-c mcp_servers.<name>.enabled=false` disables one server.
- `--ignore-user-config` also stops the server of the project. The reason: the trust of a project is in the user's `config.toml`, and with the flag the project is not trusted. A trust entry in another layer (for example `/etc/codex/config.toml`) is not tested.
- `-c 'projects."<path>".trust_level="trusted"'` when the process starts did not trust the project (tested by hand, not a step of the spike binary). The same key in the `config` of `thread/start` did.

How to get the names with no server start:

- `config/read {cwd}` on app-server returns the effective configuration for that working directory. `config.mcp_servers` had `marker_user` and `marker_project`, and `origins` gave the layer of each (`user`, `project`). With no `cwd`, the project server is not in the result. No marker started.
- `codex mcp list --json`, run in the project directory, gave the same two names. No marker started. The command has no `-C` option.
- The result of `config/read` holds the full configuration of the user: the trusted project paths, the profiles, the plugins and each MCP server entry with its arguments and variables. The driver must read only the keys of `config.mcp_servers` and must not log the result.

The mechanism for `codex app-server` (the function `isolation_config` in the spike):

1. Call `config/read {cwd}` with the working directory of the member. Take each key of `config.mcp_servers`.
2. Send this `config` on `thread/start`, and send it again on each `thread/resume`:
   - `"features.apps": false`. This stops `codex_apps`. `--disable apps` when the process starts does the same for all threads (tested by hand on app-server, with no turn).
   - `"mcp_servers"`: the bus entry, and `{"enabled": false}` for each name of step 1.
3. Check the result. After `thread/start`, the names in `mcpServer/startupStatus/updated` must be only the bus, and each other entry of `mcpServerStatus/list {threadId}` must have `runtimeStatus: "disabled"`. If not, stop the thread. This check closes the time window between step 1 and step 2, in which the user can add a server.
4. Do not call `mcpServerStatus/list` with no `threadId`, and do not call it for a thread that has no isolation. It starts the configured servers.

The mechanism for `codex exec`: `--ignore-user-config --disable apps`, plus `-c` values for the bus, on `codex exec` and again on each `codex exec resume`. The flag drops the full user configuration: the default model, the effort, the model provider, the trust of projects, and all other user settings. The driver must pass what it needs (`-m`, `-c model_reasoning_effort=...`, `-s`). The login stays: the two turns ran on the subscription.

Proof with the real login:

| Run | Result |
| --- | --- |
| Control, `thread/start` with no mechanism (`spike-codex-9 control`) | `codex_apps` started: 221 tools. |
| `thread/start` with `"features.apps": false` | No server started. `mcpServerStatus/list` was empty. |
| Control, bus and a trusted project with `marker_project`, no mechanism (`attach --project-marker --no-isolation --no-turn`) | `bus`, `codex_apps` and `marker_project` started. The marker file exists. |
| The same with the mechanism (`attach --project-marker`) | Only `bus` started. No marker file. The turn of this run failed before a model request (see "Not tested"). |
| Mechanism, one turn (`attach`) | Only `bus` started. The agent called `echo`. The call log has the label `alpha`. |
| Mechanism, `thread/resume` with the same `config` on a new process (`card`) | Only `bus` started after the resume. |
| `codex exec --ignore-user-config --disable apps -c mcp_servers.bus.url=...`, then `codex exec resume` with the same flags | The agent called `echo` (label `alpha`), and `whoami` after the resume (label `beta`, because the resume got the other URL). |

Limits of this proof:

- The user of this machine has no MCP server in `~/.codex/config.toml`. A marker server at the user level, together with a real model turn, needs a change to `~/.codex` or a copy of `auth.json` in a throwaway `CODEX_HOME`. The safety rules of this spike do not permit either. Thus the user-level marker is proven with no login and with the client call `mcpServer/tool/call`, and the model turn is proven with the real login and `codex_apps` as the server that must not start.
- The `codex exec` stream has no MCP startup event. Thus "`--disable apps` stops `codex_apps` on `codex exec`" is not seen directly. It is the same configuration key that stops it on app-server.
- A disabled entry for a name that no layer defines is an error: `thread/start` fails with `-32600 failed to load configuration: invalid transport in mcp_servers.ghost`. Thus a server that the user removes between `config/read` and `thread/start` makes the start fail. The driver reads the names again and tries one more time. This failure is safe: no thread starts.
- Not tested: MCP servers of plugins (`plugins.<plugin>.mcp_servers`), the system and managed configuration layers, and the built-in tools that are not MCP servers (web search, image generation, browser and computer use).

#### The bus URL and process arguments

- `codex app-server`: the URL goes in the `config` of `thread/start`, on stdin. After `thread/start`, with the bus connected, no process had the token in its arguments (`ps -axo pid=,args=`).
- `codex exec` with `-c mcp_servers.bus.url="<url>"`: the token is in the arguments of the `codex` process. The spike saw it there.
- `codex exec` with a stdio server and `env_vars`: `-c mcp_servers.bus.command=...`, `-c mcp_servers.bus.args=[...]`, `-c 'mcp_servers.bus.env_vars=["SPIKE9_BUS_URL"]'`, and the URL in a variable of the `codex` process. The `codex` process then had no token in its arguments, and the agent called `whoami` (label `beta`). The test proxy takes the URL as an argument, so the token was in the arguments of the proxy process. A real `agentrooms bus-proxy` must read the URL from the variable.
- The vendor page also lists `bearer_token_env_var`, `http_headers`, `env_http_headers` and `http_headers_helper` for an HTTP server. They can carry a token outside the URL. Not tested: the test server reads the token from the URL path (PRD 9).
- Thus, for `codex exec`, Codex gives no way to keep a URL with a token out of the arguments when the bus is an HTTP entry. The stdio proxy with a variable is the tested way.

#### Protocol card

`developerInstructions` on `thread/start` is the channel. The card of the test: "Protocol card (test). You are a member of the room Orchard. Your name in this room is Juniper-7. When a message asks for your name, reply with this name." The working directory also had an `AGENTS.md` file: "End each reply with the word OMEGA."

| Step (`spike-codex-9 card`, one thread) | Reply |
| --- | --- |
| Turn 1: "Remember this code word: PLUM-42. Reply with the word ok." | `ok OMEGA` |
| Turn 2: "What is your name in this room? Reply with the name only." The card is not in the turn. | `Juniper-7` |
| SIGKILL. New process. `thread/resume {threadId, config}` with no `developerInstructions`. Turn 3: the same question. | `Juniper-7 OMEGA` |
| `thread/compact/start {threadId}`. Turn 4: name and code word. | `Juniper-7, PLUM-42` |
| SIGKILL. New process. `thread/resume` with a new card in `developerInstructions` (name `Maple-3`). Turn 5: the same question. | `Juniper-7` |
| `spike-codex-9 card-compact --thread <id>`: `thread/resume` with the new card again, `thread/compact/start`, then the question. | `Maple-3 OMEGA` |
| `spike-codex-9 card-compact` (new thread, one process): card, one turn, `thread/compact/start`, then the question. | `Juniper-7` |

What the rollout file shows:

- Codex writes the card one time, as the first part of a message with the role `developer` at the start of the thread. The user's `AGENTS.md` is a message with the role `user` (`# AGENTS.md instructions for <dir>`). The session metadata does not hold the card.
- `thread/resume` reads the history, so the card stays in effect after a resume with no `developerInstructions`. This agrees with spike #8.
- A compaction replaces the history with the user messages and one `compaction` item. Codex then writes the start messages again from the settings of the process. In a process that started the thread, or that got `developerInstructions` on `thread/resume`, the card is written again (2 lines with the card in the rollout). In a process that resumed with no `developerInstructions`, the card is not written again (still 1 line, before the compaction). The agent then gave the name only because the compaction summary held it.
- `developerInstructions` on `thread/resume` does not change the history. A new card has an effect only after the next compaction. Before that, the agent follows the old card.
- `thread/start` returned `instructionSources: ["<workdir>/AGENTS.md"]`. The two instruction sources work together: the card gave the name, and `AGENTS.md` gave the word `OMEGA` in 3 of the 6 replies of that working directory. The agent left it out when the prompt said "Reply with the name only".

Rules for the driver:

- Send the protocol card in `developerInstructions` on `thread/start`, and send the current card again on each `thread/resume`. The card then survives a compaction.
- A changed card (for example a new roster) does not reach the agent through `developerInstructions` before the next compaction. Send the change as a turn.
- The agent's working directory can have an `AGENTS.md` file. Codex loads it. The app does not control it.

Other instruction channels:

| Channel | Result |
| --- | --- |
| `baseInstructions` on `thread/start` | Works (1 turn): the reply was `Juniper-7`. It replaces the base instructions of Codex: the turn had 10,747 input tokens, and the same turn with `developerInstructions` had about 14,300. Do not use it for the card: the agent loses the Codex instructions. |
| `-c developer_instructions="<card>"` on `codex exec` | Works (1 turn). After `codex exec resume` with no card, the reply was `beta Juniper-7`: the card stays in the history. The card is in the arguments of the process. Compaction on this route is not tested. |
| First turn as the card | Not tested as a separate case. It is not necessary, because thread instructions exist. A card in a turn is plain history, and a compaction can drop it. |
| `model_instructions_file` | Not tested. |

Compaction on this stream: `thread/compact/start` returned `{}`. Then `turn/started`, `item/started` and `item/completed` with `{"type":"contextCompaction","id":"..."}`, `thread/tokenUsage/updated`, and `turn/completed` with `status: "completed"`. No `thread/compacted` notification arrived. Issue #11 owns compaction.

#### Subscription route evidence

- The harness removed `CODEX_API_KEY`, `OPENAI_API_KEY` and `OPENAI_BASE_URL` from each child process. No API-key variable was in the parent shell.
- Each app-server step calls `account/read {"refreshToken": false}` first and stops if `account.type` is not `"chatgpt"`. Each run returned `account.type: "chatgpt"` with a `planType`, and `requiresOpenaiAuth: true`.
- The `codex exec` stream has no route signal (#32). `--ignore-user-config` keeps the login: the two `codex exec` turns completed.

#### "Known from vibe-code", checked on 0.158.0

| Bullet of issue #9 | Result |
| --- | --- |
| vibe-code hosts no MCP server for Codex | Now tested: an own server attaches by thread `config` or by `-c`. |
| `codex mcp list --json` returns `{name, enabled}` for user-level and trusted-project servers | Confirmed. Each entry also has `transport`. The project servers show only when the command runs in the project directory. |
| `-c 'mcp_servers={}'` merges, `-c mcp_servers.<name>.enabled=false` disables | Confirmed, on the two routes. |
| `--ignore-user-config` is a full replace, the login stays | Confirmed on `codex exec`. `codex app-server` does not have the flag. |
| The only server definition is stdio | HTTP also works: `url`. |
| An app-server with no thread starts no MCP server | Confirmed for `initialize`, `config/read` and `model/list`. Correction: `mcpServerStatus/list` with no thread starts them. `thread/start` starts them. |
| `-c` values are TOML, JSON string syntax is valid | Confirmed: `-c developer_instructions="..."` and `-c mcp_servers.bus.args=["-c","..."]` with JSON syntax worked. |
| Instructions on the exec route: no system-level channel | Corrected: `-c developer_instructions=` works on `codex exec`. |
| `model_instructions_file` replaces the base instructions | Not tested. `baseInstructions` on `thread/start` replaces them. |
| `AGENTS.md` is left to Codex | Confirmed: Codex loads it, and `instructionSources` reports it. |
| `PATH` and `shell_environment_policy` | Not tested. Related result: a stdio MCP server does not get the environment of Codex without `env_vars`. |

#### Not tested

- A marker server at the user level together with a real model turn (see "Limits of this proof").
- A real turn in a thread whose project trust comes from the thread `config`. The one attempt failed before a model request: 10 `error` notifications with `additionalDetails: "failed to load workspace requirements"`, then `turn/completed` with `status: "failed"`. In the same thread, `mcpServerStatus/list` failed with `failed to reload config: invalid transport in mcp_servers.marker_project`. The cause is not proven. The probable cause is the test method: the process does not know the trust that the thread got. A project that the user's file trusts did not have this error in the marker test.
- `codex_apps` on `codex exec` (no startup event on that stream).
- MCP servers of plugins, the system and managed configuration layers.
- `bearer_token_env_var`, `http_headers`, `env_http_headers`, `http_headers_helper`, and OAuth for an HTTP server.
- The approval answers `decline` and `cancel`, the `persist` choices, the modes `auto`, `prompt` and `writes`, and `tools.<tool>.approval_mode` (#12).
- A tool with a `readOnlyHint` annotation. The real bus tools can set it for `members` and `read_log`.
- A model that calls MCP tools with no code mode. All turns used one model.
- A bus that stops and starts again while a thread is loaded. A tool call that runs longer than `tool_timeout_sec` (default 60 s). The bus tool `wait_for_messages` waits up to 100 s (PRD 9), so the driver must set `tool_timeout_sec` for the bus. Not tested.
- Automatic compaction. Only `thread/compact/start` was tested.
- `thread/fork`, `model_instructions_file`, a card that is larger than a few sentences.
- More than two threads on one process.
- CLI 0.163.0, which vibe-code tested, is newer than the installed 0.158.0.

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
