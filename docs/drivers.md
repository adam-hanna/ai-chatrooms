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
| #9 | Bus attach, MCP isolation, protocol card | | | |
| #10 | Turn control: interrupt, steer, model and effort | Pass on `codex app-server`. `turn/interrupt` stopped the turn in 11 of 11 runs with an active turn. `turn/steer` works. Model and effort change on `turn/start`. See "Turn control (#10)". Cautions: a command that the agent started stays alive after an interrupt, an interrupt before `turn/started` fails, and the stream does not report the model or the effort of a turn. | codex-cli 0.158.0 | 2026-12-03 |
| #11 | Context: compaction, context usage | | | |
| #12 | Permissions: approval round trip, presets | | | |

### Capabilities (PRD 6.1)

| Capability | Tested value | Evidence |
| --- | --- | --- |
| `resume` | `true` | `thread/resume {threadId}` on a new process, after SIGKILL of the old process when idle and in the middle of a turn. The next turn gave the code word from turn 1. Logs `codex-lifecycle-b-*`, `codex-lifecycle-c-*`. |
| `list_sessions` | `true` | `thread/list {cwd, sourceKinds}` returned the thread of that working directory with `preview`, `cwd`, `updatedAt`. Log `codex-list-*`. |
| `steer` | `true` | `turn/steer {threadId, expectedTurnId, input}` returned `{turnId}` in 3 of 3 runs. The agent got the text in the same turn, after the model request or the command that was in progress. The reply followed the steered text in 2 of 3 runs. A second `turn/start` on an active turn does the same. Fixture `app-server-steer`. |
| `compact` | | |
| `set_model_live` | `true` | `model` on `turn/start` changed the model for that turn and for the later turns, on a live thread and with no restart. The rollout file shows the new model for the turn. `model` on `thread/resume` also changes it. Caution: the server does not check the name. A bad name fails the turn and stays on the thread. Fixture `app-server-model-effort`. |
| `effort_levels` | `[low, medium, high, max]` for each model in the list on 2026-12-03. Read it from `model/list` at runtime, for each model. | `supportedReasoningEfforts` of each model holds `low`, `medium`, `high`, `xhigh`, `max`, and for some models also `ultra`. The normalized levels map to the Codex values of the same name. Real turns ran with `low` and with `max`. `medium` and `high` are in the list, but this spike ran no turn with them. `xhigh` and `ultra` have no normalized level. Fixture `app-server-model-list`. |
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
| 6.2 Steer | `turn/steer` | Correct. The parameters are `{threadId, expectedTurnId, input}`. The steered text is not injected at once. The agent gets it when the model request or the tool call in progress ends, in the same turn. No new `turn/started` arrives. A second `turn/start` on a thread with an active turn does not fail and does not start a turn: it behaves as a steer and returns the ID of the active turn. Thus the supervisor must keep "one turn at a time" itself. (#10) |
| 6.2 Interrupt | `turn/interrupt` | Correct, with three conditions. (1) The request fails with `-32600 no active turn to interrupt` when it arrives before the notification `turn/started`, and the turn then runs to its end. The driver must wait for `turn/started`. (2) A shell command that the agent started stays alive after the interrupt. The server does not stop it. (3) The `item/completed` notification of that command arrives after `turn/completed`, when the process ends. (#10) |
| 6.2 Model and effort | `model` on `thread/start`, `effort` on `turn/start`. `model/list` returns each model's effort options. | Correct, and there is more. `model` is also a member of `turn/start` and of `thread/resume`. The two values apply to that turn and to the later turns. The server does not check them: a bad value fails the turn with HTTP 400 and stays on the thread. No notification of a turn holds the model or the effort. The notification `thread/settings/updated` is in the schema, but it did not arrive. The proof of the values is the `thread/start` and `thread/resume` results and the `turn_context` lines of the rollout file. (#10) |
| 6.3 Effort levels | `low`, `medium`, `high`, `max` | Codex has six values: `low`, `medium`, `high`, `xhigh`, `max`, `ultra` (`ultra` only for some models). The four normalized levels map by name. `xhigh` and `ultra` are not available through the normalized setting. Proposal: keep the four levels for v1, and let the driver ignore values that it does not know. (#10) |
| 6.1 `set_model` | `async fn set_model(&mut self, model: &str, effort: Effort)` | Codex has no separate request for this. The driver keeps the two values and sends them as `model` and `effort` on the next `turn/start`. (#10) |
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

### Turn control (#10)

Tested on 3 December 2026 with codex-cli 0.158.0 on macOS, on the subscription login (ChatGPT plan). The spike code is `spikes/codex/src/bin/spike-codex-10.rs`. `spikes/README.md` tells how to run it. The raw logs are in `spikes/logs/` (not in git). Scrubbed recordings are in `spikes/fixtures/codex-0.158.0/`: `app-server-interrupt`, `app-server-steer`, `app-server-model-effort`, `app-server-model-list`, `exec-sigint`.

The spike started 33 turns: 30 on app-server and 3 on `codex exec`. Two of them failed on purpose with HTTP 400 before the model ran. All turns used `gpt-6-luna` or `gpt-5.6-luna`. All but one used the effort `low`. Each thread ran in a new directory in the temporary directory of the system, with `git init`, the `read-only` sandbox and `approvalPolicy: "never"`.

The sources are the tested behaviour, the schema that the CLI prints (`codex app-server generate-ts --out <dir>`), and the vendor page. The sections "Steer an active turn", "Interrupt a turn" and "Start a turn" of the vendor page were read. They agree with the tested behaviour, unless the text says otherwise.

#### Subscription route evidence

- The harness removed `CODEX_API_KEY`, `OPENAI_API_KEY` and `OPENAI_BASE_URL` from each child process. No API-key variable was in the parent shell.
- Each app-server process of this spike returned `account.type: "chatgpt"` and a `planType` (`<plan>`) from `account/read {}`. This is the signal of issue #32.
- The `codex exec` stream has no account member (see "Session lifecycle (#8)"). On that route the evidence is the removed variables.
- One failed turn confirms the route. The error of the turn with a bad model name was `The 'spike-no-such-model' model is not supported when using Codex with a ChatGPT account.`

#### `turn/interrupt`

```json
{"id":4,"method":"turn/interrupt","params":{"threadId":"<thread id>","turnId":"<turn id>"}}
{"id":4,"result":{}}
{"method":"thread/status/changed","params":{"threadId":"<thread id>","status":{"type":"idle"}},"emittedAtMs":1796335539279}
{"method":"turn/completed","params":{"threadId":"<thread id>","turn":{"id":"<turn id>","items":[],"itemsView":"notLoaded","status":"interrupted","error":null,"startedAt":1796335534,"completedAt":1796335539,"durationMs":4433}},"emittedAtMs":1796335539279}
```

- The parameters are `threadId` and `turnId`. The two are necessary. The result is `{}`.
- The final notification of an interrupted turn is `turn/completed` with `turn.status: "interrupted"`, `turn.error: null` and `turn.items: []`. Map it to `StopReason::Interrupted`.
- `thread/status/changed {type: "idle"}` comes directly before it.
- Time from the send of `turn/interrupt` to `turn/completed`: 2 to 14 ms in the 11 runs.
- No text delta arrived after `turn/completed`.

Runs. Each run is one turn with one interrupt. The threads stayed usable: a plain turn (`Reply with the word ok.`) completed after runs 1, 2, 7, 10 and 11.

| Run | State of the turn at the interrupt | Result |
| --- | --- | --- |
| 1 | Text stream, after 9 deltas | `interrupted` |
| 2 | A shell command (`sleep 60`) in progress for 2 s | `interrupted` |
| 3 | 600 ms after `turn/start`, before the first text | `interrupted` |
| 4 | Text stream, after 47 deltas. Two `turn/interrupt` requests, one directly after the other. | `interrupted`. The two requests got `{}`. One `turn/completed` arrived. |
| 5 | A shell command in progress for 0.3 s | `interrupted` |
| 6 | Text stream, after 2 deltas | `interrupted` |
| 7 | A model request after a refused MCP tool call | `interrupted` |
| 8 | A shell command in progress for 2 s | `interrupted` |
| 9 | Directly after the notification `turn/started` (27 ms after `turn/start`) | `interrupted` after 2 ms |
| 10 | A shell command in progress for 4 s, after a text item | `interrupted` |
| 11 | A shell command in progress for 2 s. The spike did not kill the command. | `interrupted`. The next turn completed while `sleep` was alive. |

The interrupt worked in 11 of 11 runs in which the turn was active. Three more runs gave no valid interrupt:

- **Interrupt before `turn/started`.** The spike sent `turn/interrupt` 1 ms after the `turn/start` response, before the notification `turn/started`. The request failed: `{"code":-32600,"message":"no active turn to interrupt"}`. The turn then ran to its end (24 s, 1,306 deltas). The driver must wait for `turn/started` before it sends `turn/interrupt`, or it must send the request again after `turn/started`.
- In one run the agent did not run the command and replied `done`. In one run the MCP tool call was refused and the turn completed before the trigger. No interrupt was sent in these two runs.

Errors:

| Request | Response |
| --- | --- |
| `turn/interrupt` with a wrong `turnId`, while a turn runs | `{"code":-32600,"message":"expected active turn id <wrong id> but found <active id>"}`. The turn continues. |
| `turn/interrupt` when no turn runs (correct or wrong `turnId`) | `{"code":-32600,"message":"no active turn to interrupt"}` |
| A second `turn/interrupt` for the same turn, sent before the first response | `{}` |

What an interrupted turn holds in the history (`thread/read {threadId, includeTurns: true}`):

- The turn has `status: "interrupted"` and `error: null`.
- It holds the `userMessage` item, each item that was complete (for example a `commentary` text before a command), and the `commandExecution` or `mcpToolCall` item that was in progress.
- It does not hold the partial text of a reply that was streaming. The client must keep the deltas if the user must see them.
- The turn of run 9 has no items. The prompt of a turn that is interrupted that early is not in the thread.
- An interrupt in a text stream gives no `thread/tokenUsage/updated` for the stopped model request. The tokens of that request are not reported.
- The next turn knows about the interrupt. On a later `codex exec resume` of a killed turn, the agent said that the command "was aborted".

**A command that the agent started stays alive.** This is an input to issue #18.

- In runs 2, 5, 8, 10 and 11, the agent ran `/bin/zsh -lc 'sleep <n>'`. After `turn/completed` with `interrupted`, `pgrep` still showed the `sleep` process. In runs 8 and 10 the spike checked 0.5 s, 2 s and 5 s after the end of the turn. The process was alive each time. The spike then killed it with `pkill`.
- The server sends the `item/completed` notification of the command only when the process ends. It arrived after `turn/completed`, with the `turnId` of the interrupted turn, `status: "failed"` and `exitCode: 143` (the exit code is from the `pkill` of the spike). The driver must accept an item notification for a turn that is complete.
- The `commandExecution` item has `source: "unifiedExecStartup"` and a `processId`. The spike did not find how to stop such a process through the protocol. Not tested: `command/exec/terminate`, `thread/unsubscribe`, and a normal exit of app-server.
- SIGKILL of the app-server process while a command runs also leaves the `sleep` process alive (one run, checked for 5 s).
- Thus `turn/interrupt` stops the turn, not the work of a tool. The supervisor needs its own process cleanup.

#### `turn/steer`

```json
{"id":5,"method":"turn/steer","params":{"threadId":"<thread id>","expectedTurnId":"<active turn id>","input":[{"type":"text","text":"New instruction: when the command ends, reply with the word BRAVO-7 and not with ALPHA.","text_elements":[]}]}}
{"id":5,"result":{"turnId":"<active turn id>"}}
```

- The parameters are `threadId`, `expectedTurnId` and `input`. `input` has the same form as on `turn/start`. The schema also has an optional `clientUserMessageId`. Not tested.
- The result is `{turnId}`, the ID of the active turn. The response came in 1 to 3 ms.
- No `turn/started` arrives. The vendor page says that `turn/steer` accepts no `model`, `cwd`, `sandboxPolicy` or `outputSchema`.

When the agent sees the steered text. The response to `turn/steer` only says that the server accepted the text. The server gives the text to the model at the next model request of the turn. The notifications that show this are a second `userMessage` item in the same turn:

```json
{"method":"item/started","params":{"item":{"type":"userMessage","id":"<item id>","clientId":null,"content":[{"type":"text","text":"New instruction: ...","text_elements":[]}]},"threadId":"<thread id>","turnId":"<active turn id>","startedAtMs":1796335600814},"emittedAtMs":1796335600814}
{"method":"item/completed","params":{"item":{"type":"userMessage", ...},"threadId":"<thread id>","turnId":"<active turn id>","completedAtMs":1796335600815},"emittedAtMs":1796335600815}
```

| Run | State of the turn at the steer | When the `userMessage` item arrived | Reply |
| --- | --- | --- | --- |
| 1 | `sleep 8` in progress for 2 s. Prompt: run the command, then reply `ALPHA`. Steer: reply `BRAVO-7`, not `ALPHA`. | 5.9 s after the steer, 3 ms after the `item/completed` of the command | `ALPHA`. The agent got the text and did not follow it. |
| 2 | The same as run 1, on a new thread | 5.9 s after the steer, 5 ms after the `item/completed` of the command | `BRAVO-7` |
| 3 | A text reply in progress (after 10 deltas). Steer: `Stop the list now. Reply with the word BRAVO-8.` | 0.35 s after the steer, 9 ms after the `item/completed` of the text item | A second `agentMessage` item in the same turn: `BRAVO-8` |

- The steered text does not stop the model request or the command in progress. It waits for the end of that step. The command ran its full 8 s.
- After the steered text, the turn continues with a new model request. The turn has one `turn/completed`. `thread/read` shows the items in order: `userMessage`, `commandExecution`, `userMessage` (the steer), `agentMessage`.
- In run 3 the text item was short (the agent refused the long list), so the spike does not show if a steer waits for the end of a long text reply. It is probable, because the text arrived only after `item/completed`. Not tested with a long stream.
- For the supervisor: a steer is not an interrupt. To change the work of the agent at once, send `turn/interrupt` and then a new turn.

Errors:

| Request | Response |
| --- | --- |
| `turn/steer` with a wrong `expectedTurnId`, while a turn runs | ``{"code":-32600,"message":"expected active turn id `<wrong id>` but found `<active id>`"}``. The turn continues. |
| `turn/steer` when no turn runs | `{"code":-32600,"message":"no active turn to steer"}` |

The schema has the error `activeTurnNotSteerable {turnKind: "review" | "compact"}`. Thus a compaction turn (#11) does not accept a steer. Not tested.

**A second `turn/start` while a turn runs.** The spike sent `turn/start` with the text `Reply with the word CHARLIE-9.` while `sleep 8` was in progress. The response was a normal `turn/start` result, but `turn.id` was the ID of the active turn. No `turn/started` arrived. The text arrived as a `userMessage` item after the command, as with `turn/steer`, and the reply was `CHARLIE-9`. Thus the server does not refuse and does not queue a second turn. It steers. A comment in the schema of `turn/start` agrees ("Ignored when this request steers an already-active turn"). The vendor page does not describe this. The driver must use `turn/steer`, because `expectedTurnId` protects against a steer into the wrong turn.

#### Model and effort

At the start:

- `thread/start {model: "gpt-6-luna", ...}`. The result has `model: "gpt-6-luna"` and `reasoningEffort: "high"`. `high` is the value of the user's `config.toml`, not the `defaultReasoningEffort` of the model (`medium`).
- `thread/start` has no `effort` member. Send `effort` on the first `turn/start`, or `config: {"model_reasoning_effort": "<level>"}` on `thread/start` (tested in #8).

On a live thread, on one process, with no restart:

| Turn | Members on `turn/start` | `turn_context` line of the rollout file | Other evidence |
| --- | --- | --- | --- |
| 1 | `effort: "low"` | `model: "gpt-6-luna"`, `effort: "low"` | `reasoningOutputTokens: 0`. No `reasoning` item. |
| 2 | `effort: "max"` | `model: "gpt-6-luna"`, `effort: "max"` | One `reasoning` item (`item/started`, `item/completed`, with empty `summary` and `content`). `reasoningOutputTokens: 9`. |
| 3 | `model: "gpt-5.6-luna"`, `effort: "low"` | `model: "gpt-5.6-luna"`, `effort: "low"` | `inputTokens` changed from 14,671 to 18,797 for a prompt of the same size. The agent said "I'm Codex, based on GPT-5." |
| 4 | `effort: "spike-bad-effort"` | `model: "gpt-5.6-luna"`, `effort: "spike-bad-effort"` | The turn failed. The line also shows that the model of turn 3 stayed. |
| 5 | `model: "spike-no-such-model"`, `effort: "low"` | `model: "spike-no-such-model"`, `effort: "low"` | The turn failed. |
| 6, new process | none. Before it: `thread/resume {threadId, model: "gpt-6-luna", config: {"model_reasoning_effort": "low"}}` | `model: "gpt-6-luna"`, `effort: "low"` | The `thread/resume` result has `model: "gpt-6-luna"`, `reasoningEffort: "low"`. The turn completed. |

- The effort changes between two turns: `effort` on `turn/start`. Proven by turns 1 and 2.
- The model changes on a live thread: `model` on `turn/start`. Proven by turn 3. The change stays for the later turns (turn 4, and the `thread/resume` result below).
- The model also changes on `thread/resume` with `model`. The server then sends ``warning {message: "This session was recorded with model `<old>` but is resuming with `<new>`. ..."}``. The turn completes.
- `thread/resume {threadId}` on a new process after turn 5 returned `model: "spike-no-such-model"`, `reasoningEffort: "low"`. Thus the last values of `turn/start` persist, also bad values.

Where the values are visible. Issue #10 asks to prove the two values from the stream. The stream does not hold them:

- No notification of a turn has a `model` or an `effort` member: not `turn/started`, not `turn/completed`, not the items.
- The schema has the notification `thread/settings/updated {threadId, threadSettings: {model, effort, ...}}`. It did not arrive in this spike. The spike sent no capability in `initialize`. Not tested: `initialize` with `capabilities.experimentalApi`.
- `model/rerouted {threadId, turnId, fromModel, toModel, reason}` is in the schema. It did not arrive.
- The values are in the `thread/start` result, in the `thread/resume` result, in `thread/read` and `thread/list` (`thread.model`, `thread.reasoningEffort`), and in the `turn_context` lines of the rollout file.
- The only signs in the stream are indirect: the `reasoning` item and `reasoningOutputTokens` for the effort, and the errors below for bad values.
- For the driver: record the model and the effort that the driver sent. To check them, call `thread/read {threadId}`. It spends no turn.

Bad values. The server accepts each string and the turn starts. The vendor refuses the model request, and the turn fails in 0.2 to 0.7 s:

```json
{"method":"error","params":{"error":{"message":"{\"type\":\"error\",\"error\":{\"message\":\"Invalid response.create payload: Invalid value: 'spike-bad-effort'. Supported values are: 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', and 'max'.\",\"type\":\"invalid_request_error\",\"param\":null,\"code\":null},\"status\":400}","codexErrorInfo":"other","additionalDetails":null,"misalignment":null},"willRetry":false,"threadId":"<thread id>","turnId":"<turn id>"},"emittedAtMs":1796335619810}
```

- Then `turn/completed` with `status: "failed"` and the same object in `turn.error`. `thread/status/changed` gives `{type: "systemError"}`.
- A bad model gives ``warning {message: "Model metadata for `spike-no-such-model` not found. ..."}`` before the `turn/start` response, and then the error `The 'spike-no-such-model' model is not supported when using Codex with a ChatGPT account.` with `code: "model_not_found"`. `codexErrorInfo` is `"other"` in the two cases. The error text is JSON in a string.
- The bad value stays on the thread. Each later turn fails until a `turn/start` or a `thread/resume` sends a good value. The driver must send only values from `model/list`, and after such a failure it must send the model and the effort again.
- The error for the effort lists `none` and `minimal`. `model/list` does not list them. Not tested.

#### `model/list`

`model/list` spends no turn. Parameters, all optional: `cursor`, `limit`, `includeHidden`.

```json
{"id":2,"method":"model/list","params":{}}
```

One entry of `result.data`, complete:

```json
{"id":"gpt-6-astra","model":"gpt-6-astra","upgrade":null,"upgradeInfo":null,"availabilityNux":null,"displayName":"GPT-6-Astra","description":"Previous generation model for complex coding and professional work.","modelSpecialty":null,"hidden":false,"supportedReasoningEfforts":[{"reasoningEffort":"low","description":"Fast responses with lighter reasoning"},{"reasoningEffort":"medium","description":"Balances speed and reasoning depth for everyday tasks"},{"reasoningEffort":"high","description":"Greater reasoning depth for complex problems"},{"reasoningEffort":"xhigh","description":"Extra high reasoning depth for complex problems"},{"reasoningEffort":"max","description":"Maximum reasoning depth for the hardest problems"},{"reasoningEffort":"ultra","description":"Maximum reasoning with automatic task delegation"}],"defaultReasoningEffort":"medium","inputModalities":["text","image"],"supportsPersonality":false,"multiAgentVersion":"v2","additionalSpeedTiers":["fast"],"serviceTiers":[{"id":"priority","name":"Fast","description":"2x speed, increased usage"}],"defaultServiceTier":null,"availableAccessPrograms":{"cyber":["standard"]},"isDefault":true}
```

The models on this login on 3 December 2026 (`model/list {includeHidden: true}`, in the order of the result):

| `model` | `hidden` | `isDefault` | `defaultReasoningEffort` | `supportedReasoningEfforts` |
| --- | --- | --- | --- | --- |
| `gpt-reserve` | `true` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max` |
| `gpt-6-astra` | `false` | `true` | `medium` | `low`, `medium`, `high`, `xhigh`, `max`, `ultra` |
| `gpt-6-sol` | `false` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max`, `ultra` |
| `gpt-6-luna` | `false` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max` |
| `gpt-5.6-sol` | `true` | `false` | `low` | `low`, `medium`, `high`, `xhigh`, `max`, `ultra` |
| `gpt-5.6-terra` | `true` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max`, `ultra` |
| `gpt-5.6-luna` | `false` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max` |
| `codex-auto-review` | `true` | `false` | `medium` | `low`, `medium`, `high`, `xhigh`, `max` |

- `model/list {}` returns only the 4 models with `hidden: false`. A hidden model is in the result only with `includeHidden: true`.
- `id` and `model` were equal for each entry. Send `model` on `thread/start` and `turn/start`.
- PRD 6.2 is correct: each entry has its effort options, in `supportedReasoningEfforts`, as objects `{reasoningEffort, description}`. vibe-code did not read this member.
- Pagination works: `{limit: 1}` returned one model and `nextCursor: "1"`. `{limit: 1, cursor: "1"}` returned the next model. The last page has `nextCursor: null`. With no `limit`, all models came in one page.
- No entry has a context-window member. The context window is in `thread/tokenUsage/updated` (`modelContextWindow`, #11).
- The list is data of the vendor and it changes. The default model here is `gpt-6-astra`, and its description is "Previous generation model". Do not put a model name or an effort list in the source.

Mapping of the normalized effort levels (PRD 6.3):

| Normalized level | Codex value | Tested |
| --- | --- | --- |
| `low` | `low` | Yes, in real turns (`effort` on `turn/start`, and `-c model_reasoning_effort="low"` on `codex exec`). |
| `medium` | `medium` | In `model/list` for each model. No turn in this spike. |
| `high` | `high` | In `model/list` for each model. `high` is the value of the `thread/start` result here (from `config.toml`). No turn in this spike. |
| `max` | `max` | Yes. One real turn on `gpt-6-luna` with `effort: "max"`. The rollout file shows `effort: "max"`, and the turn had a `reasoning` item. |
| none | `xhigh` | Not tested. No normalized level maps to it. |
| none | `ultra` | Not tested. "Maximum reasoning with automatic task delegation". Only for some models. Do not offer it. |

`Capabilities.effort_levels` for a model is the set of normalized levels whose Codex value is in `supportedReasoningEfforts` of that model.

#### Kill of a `codex exec` process, compared with `turn/interrupt` (input to #19)

The spike started `codex exec --json -m gpt-6-luna -c model_reasoning_effort="low" -s read-only --skip-git-repo-check -C <cwd> -` with a prompt that runs `sleep 59`. It sent a signal to the `codex` process 2 s after `item.started` of the command. One run for each signal.

| Question | `turn/interrupt` on app-server | SIGKILL of `codex exec` | SIGINT to `codex exec` |
| --- | --- | --- | --- |
| How the turn stops | A request. The result is `{}`. | The process dies. | The process exits by itself. |
| Time to stop | 2 to 14 ms to `turn/completed` | 4 ms to the exit | 530 ms to the exit |
| Signal to the client | `turn/completed` with `status: "interrupted"` | None. Stdout closes. Exit by signal 9. | None on stdout: no `turn.completed` and no `turn.failed`. Exit code 1. One `ERROR` log line on stderr. |
| The command of the agent (`sleep`) | Stays alive | Stays alive (checked for 5 s) | Stopped. `pgrep` found no process 0.5 s after the exit. |
| The turn in the history | `interrupted`, with the user message and the command item | `interrupted`, with the user message only. The command item is lost. | `interrupted`, with the user message and the command item |
| The next turn | A new `turn/start` on the same process. It completed in 0.6 to 1.2 s. | `codex exec resume <id>`: a new process. The turn completed. The agent said: "I last ran `sleep 59`; it was aborted, so I don't have a completed result." Stderr had one line: `ERROR codex_core::util: Custom tool call output is missing for call id: <id>`. | Not tested. |
| Partial text of the reply | The deltas that arrived before the interrupt. Not in the history. | None. This route has no deltas. | None. |
| Steer | `turn/steer` | Not possible | Not possible |
| Model and effort for the next turn | Members of `turn/start`. The values stay. | `-m` and `-c model_reasoning_effort` on each `codex exec resume` (#8). | The same. |

Summary for #19:

- On app-server, an interrupt is a clean protocol step. The client gets a final notification with a stop reason, and the thread and the process stay usable.
- On `codex exec`, a stop has no final event. The driver must make the stop reason itself from the exit status. SIGINT is the better signal on that route: the process stops the command of the agent and records the command item. SIGKILL does neither.
- On app-server, the command of the agent stays alive after `turn/interrupt`. This is the one point where `codex exec` with SIGINT did better. Issue #18 must solve it for the app-server route.
- Steer exists only on app-server.

#### "Known from vibe-code" in issue #10, checked on 0.158.0

| vibe-code note | Result on 0.158.0 |
| --- | --- |
| No interrupt and no steer. The stop is SIGKILL of `codex exec`. | `turn/interrupt` and `turn/steer` work on app-server. See above. |
| State after a kill: not measured | Measured for SIGKILL and SIGINT of `codex exec` (table above), and for SIGKILL of app-server (#8). The thread resumes after SIGKILL. A resume after SIGINT was not run. |
| Model on the exec route: `-m <name>` | Confirmed with `-m gpt-6-luna` (3 runs). |
| Effort on the exec route: `-c model_reasoning_effort="<effort>"`; `max` not proven | `low` confirmed. `max` on the exec route was not tested. `max` is in `model/list` for each model, and `effort: "max"` on `turn/start` works. |
| Send model and effort again on each `codex exec resume` | Not tested again. #8 confirmed it. |
| `model/list`: parameters `{}` or `{cursor}`, result `{data:[{model\|id, displayName, description, hidden, isDefault}], nextCursor}` | Confirmed. More parameters: `limit`, `includeHidden`. More members: see the complete entry above. `model/list {}` returns no hidden entry, so the rule "ignore `hidden: true`" has an effect only with `includeHidden: true`. |
| It works on the subscription login and spends no tokens. No context-window member. | Confirmed. |
| Effort options in `model/list` | Confirmed: `supportedReasoningEfforts` and `defaultReasoningEffort`. |
| Not a promised interface | No change. Keep the parser strict and keep no fallback list. |
| Drift of the default model | The default model is `gpt-6-astra` today. Read it from `isDefault`. |

#### Other findings

- **An MCP tool call needs an approval.** The issue proposes the `slow` tool of the test MCP server to keep a turn running. The spike added the server with `config: {"mcp_servers": {"spikebus": {"url": "http://127.0.0.1:<port>/mcp/<token>"}}}` on `thread/start`. The server started (`mcpServer/startupStatus/updated {name: "spikebus", status: "ready"}`) and the agent called the tool. With `approvalPolicy: "never"`, the call failed at once: `mcpToolCall` item with `error: {"message": "MCP tool call requires approval, but approval policy is never"}`. The test server got no call. Thus the spike used `sleep` to keep a turn running. Issues #9 and #12 own this question: the bus tools must run with no approval prompt.
- **The agent does not always run the command.** In one run the agent replied `done` and ran no command. A test that waits for a tool call needs a timeout.
- **`thread/status/changed`** gives `{type: "systemError"}` after a failed turn. The thread is still usable: the next turn with good values completed.

#### Not tested

- A steer into a long text stream, and a steer into a compaction or review turn (`activeTurnNotSteerable`).
- More than one steer in one turn. Input types other than `text`.
- An interrupt while an approval request waits (#12), and an interrupt in a compaction turn (#11).
- An interrupt of a real MCP tool call in progress. The call was refused before it started (see "Other findings").
- How to stop the command of an interrupted turn through the protocol. `command/exec/terminate`, `thread/unsubscribe` and a normal exit of app-server (closed stdin, SIGTERM) are candidates for #18.
- `codex exec resume` after SIGINT. SIGTERM to `codex exec`.
- The efforts `medium`, `high`, `xhigh`, `ultra`, `none` and `minimal` in a real turn. `max` on the `codex exec` route.
- `thread/settings/updated` with `capabilities.experimentalApi`. `model/rerouted`.
- The other members of `turn/start`: `cwd`, `approvalPolicy`, `sandboxPolicy`, `summary`, `serviceTier`, `outputSchema`.
- A model change in the middle of a turn. The protocol has no request for it: `turn/steer` accepts no `model`.
- A rate limit. The spike hit none: `usedPercent` stayed 0.
- Old CLI builds, and CLI 0.163.0, which vibe-code tested.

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
