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
| #7 | Permissions: request round trip, presets | Done. The round trip works in both process models, by an MCP tool and by control requests on stdio. A wait of 330 s completes on the control route and on a stdio MCP server. On a Streamable HTTP MCP server it fails with the default settings and completes with a per-server `timeout` or with progress notifications. `acceptEdits` allows more than the "Edit in worktree" preset of PRD 6.4. See "Permissions (#7)". | 2.1.335 | 3 Dec 2026 |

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
| `permission_requests` | `true` (#7), in both process models. | A request arrived with the tool name and the exact input. An allow answer ran the action. A deny answer stopped it, and the reason reached the agent. Tested through `--permission-prompt-tool mcp__<server>__<tool>` (works with stdin closed) and through `--permission-prompt-tool stdio` (`can_use_tool` control requests, needs stdin open). |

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
| 6.2 Permission requests | "`--permission-prompt-tool` points at a bus tool that blocks until the user answers." | Confirmed, with limits. `claude --help` of 2.1.335 does not show the flag, but the flag works and the vendor CLI reference documents it. The value is `mcp__<server>__<tool>`. A tool on a stdio MCP server can block for 330 s. A tool on a Streamable HTTP server cannot with the default settings: a silent JSON answer fails after 60 s, and an SSE answer fails after 300 s with no progress. Each of two settings made a 330 s wait complete: `"timeout": <ms>` in the server entry of the MCP config, or `notifications/progress` on the SSE answer. The bus is an HTTP server (PRD 9), so the bus tool needs one of them, or the stdio proxy, or the route below. (#7) |
| 6.2 Permission requests | Only the MCP tool is named. | A second route exists and is tested: `--permission-prompt-tool stdio`. The CLI then writes a `control_request` with `subtype: "can_use_tool"` on stdout, and the driver answers with a `control_response` on stdin. It needs `--input-format stream-json` with stdin open. It needs no MCP tool and no bus call, it waited 330 s, and its request holds more data (`permission_suggestions`, `blocked_path`, `decision_reason`, `description`). (#7) |
| 6.2 Permission requests | "`--permission-mode` sets the baseline." | Confirmed. The mode is not stored in the session: a `--resume` with no flag starts in `default`. Pass the flag on each process start. A long-lived process accepts a change between turns: control request `set_permission_mode`. A change to `bypassPermissions` works only when the process started with `--allow-dangerously-skip-permissions` (or in bypass mode). (#7) |
| 6.4 Ask | "Every file edit and command asks the user." | Not each command. Read-only commands such as `ls` run with no request. A call of an MCP tool, the bus tools included, also causes a request unless `--allowedTools` names the tool. With no route for requests, nothing asks: the CLI denies each action. (#7) |
| 6.4 Edit in worktree | "Edits inside the agent's working directory are allowed. Commands and anything outside ask." | `acceptEdits` also allows some shell commands on paths in the working directory with no request. Tested: `touch b.txt` and `rm a.txt`. The vendor page lists `mkdir`, `touch`, `rm`, `rmdir`, `mv`, `cp` and `sed`. Other commands (`python3 -c ...`) and each path outside the working directory cause a request. Thus an agent in this preset can delete files in its working directory with no request. (#7) |
| 6.4 Full auto | "Nothing asks." | Confirmed for a file write in and outside the working directory and for a shell command. The vendor page says that some actions still end in a prompt or a denial in this mode (critical-path removals, explicit ask rules). Not tested. (#7) |
| 4, F6 | "Always allow this for this agent" | The allow answer can carry the rule: `updatedPermissions` with `destination: "session"` works on both routes. The rule lives in the process only. After `--resume` in a new process the CLI asks again. With one process per turn, the app must keep the rule itself and pass it again (for example as `--allowedTools`), or answer the request itself. (#7) |
| 4, F6 | "Deny with a reason" | The reason reaches the agent as the text of the tool result. With `"interrupt": true` in the deny answer, the turn stops and the reason does not reach the agent. (#7) |
| 9 `permission_prompt` | "Parameters: as the Claude CLI defines for its permission prompt tool" | The CLI calls the tool with `{"tool_name": string, "input": object, "tool_use_id": string}`. The tool must return one text block that holds JSON: `{"behavior":"allow","updatedInput":{...}}` or `{"behavior":"deny","message":"..."}`. See "Permissions (#7)" for the optional members. (#7) |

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

### Permissions (#7)

Tested on 3 Dec 2026 with Claude Code 2.1.335 on macOS, on a Claude subscription login. The spike binaries are `spike-claude-7` and `spike-claude-7-mcp` in `spikes/claude/src/bin/`. `spikes/README.md` tells how to run each test. The raw logs are in `spikes/logs/` (not in git). Scrubbed recordings are in `spikes/fixtures/claude-2.1.335/permissions/`. The spike spent 34 real turns, all with `--model haiku --effort low`.

#### Conditions of each run

- **Subscription login.** The harness removed the API-key variables from each child. None was set in the shell. In each of the 34 turns, `system/init` had `"apiKeySource":"none"` and `"served_by_anthropic":true`, and `result.modelUsage.<model>` had `"provider":"firstParty","costBasis":"list"`. `claude auth status --json` gave `"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty"` and a `subscriptionType`. The spike hit no rate limit.
- **Nested session.** The spike ran inside a Claude Code session and removed the nested-session variables from each child, as spike #3 did. No run started from a GUI app (#33).
- **Working directory.** Each agent ran in a new `git init` directory below `$TMPDIR`. A second throwaway directory, not below the first, was the "outside" target. Each action that a prompt asked for was harmless: `touch`, `rm` of a file that the same turn made, `python3 -c "print(7)"`, `ls`, a `Write` of a file with the content `hi`.
- **Arguments on each run.** `-p --output-format stream-json --verbose --strict-mcp-config`, no `--bare`. The prompt was on stdin.
- **Settings of the user.** The spike did not pass `--setting-sources` or `--settings`. Thus the user settings of this machine applied. They did not allow an action without a request in the Ask tests. Permission rules in a settings file of a user can change each result below. The driver must decide if it isolates them (#4).
- **Sources.** Tested behaviour, `claude --help` of 2.1.335, and two vendor pages (`cli-reference` and `permission-modes` on code.claude.com, read on 3 Dec 2026). Where a fact comes only from a vendor page or from the text of an error message, the text says so.

#### Two routes for a permission request

The CLI has two ways to send a permission request to a client. Both are selected with `--permission-prompt-tool`. `claude --help` of 2.1.335 does not show this flag. The flag works, and the vendor CLI reference documents it.

| | MCP tool | Control request |
| --- | --- | --- |
| Flag | `--permission-prompt-tool mcp__<server>__<tool>` and `--mcp-config <file>` that defines `<server>` | `--permission-prompt-tool stdio` and `--input-format stream-json` |
| Request | MCP `tools/call` to the tool | One stdout line: `{"type":"control_request","request_id":"...","request":{"subtype":"can_use_tool",...}}` |
| Answer | The tool result: one text block that holds JSON | One stdin line: `{"type":"control_response","response":{"subtype":"success","request_id":"...","response":{...}}}` |
| Needs stdin open | No. Works with `claude -p`, text prompt, stdin closed. | Yes |
| One process per turn | Works | Works when the driver keeps stdin open until the `result` event, then closes it (exit code 0) |
| Long-lived process | Works | Works |
| Data in the request | `tool_name`, `input`, `tool_use_id` | The same, and `permission_suggestions`, `description`, `display_name`, and sometimes `blocked_path`, `decision_reason`, `decision_reason_type` |
| Wait of 330 s | Completes on a stdio server. Fails on a Streamable HTTP server with the default settings. See "How long the CLI waits". | Completes |

The name of the tool: the spike attached a server with the name `perm` in the `--mcp-config` file. Its tool has the name `permission_prompt`. The value that worked is `mcp__perm__permission_prompt`. This is the same form as the tool names in `--allowedTools`. `system/init` listed the server in `mcp_servers` with `"status":"connected"` before the first request. The vendor page says that the CLI waits for this server to connect before the first turn, up to `MCP_TIMEOUT` (30 s by default). Not tested.

The answer JSON is the same on both routes. Each request of this spike had one answer. The spike did not test two requests that wait at the same time.

#### The request

MCP route. The `params` of the `tools/call` request, byte for byte except for the path:

```json
{"_meta":{"claudecode/toolUseId":"toolu_01Aq6bKCsEuedmakhAi9A4sD","progressToken":2},"arguments":{"input":{"content":"hi","file_path":"/private/tmp/agentrooms-spike7-a77ef282/a.txt"},"tool_name":"Write","tool_use_id":"toolu_01Aq6bKCsEuedmakhAi9A4sD"},"name":"permission_prompt"}
```

- `arguments` has three members in each of the 26 requests on this route: `tool_name`, `input`, `tool_use_id`. These are the parameters of the bus tool `permission_prompt` (PRD 9).
- `input` is the exact input of the tool call. It was equal to the `input` of the `tool_use` block in the `assistant` event each time.
- `tool_use_id` is the `id` of that `tool_use` block. It can be the `PermissionId`.
- `_meta.progressToken` is present. The server can use it for progress notifications.
- The request does not hold the working directory, the session ID or the name of the agent. The app knows the agent from the member token in the URL (PRD 9), or from the process that got the control request.

Control route. One stdout line:

```json
{"type":"control_request","request_id":"8e86d25b-6fe5-43f9-9e70-e99fe92dfa44","request":{"subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash","input":{"command":"touch b.txt","description":"Create empty file b.txt"},"description":"Create empty file b.txt","permission_suggestions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"touch b.txt"}],"behavior":"allow","destination":"localSettings"},{"type":"addDirectories","directories":["/private/tmp/agentrooms-spike7-02fdbaf1"],"destination":"session"},{"type":"setMode","mode":"acceptEdits","destination":"session"}],"blocked_path":"/private/tmp/agentrooms-spike7-02fdbaf1/b.txt","tool_use_id":"toolu_017LcAyWxHHWWXs1G9Tgc7sw"}}
```

- `request_id` identifies the request for the answer. `tool_use_id` links it to the `tool_use` block.
- `permission_suggestions` holds rules that the client can send back in `updatedPermissions`. For `python3 -c "print(7)"` it held one `addRules` entry. For a `Write` in the working directory it held `{"type":"setMode","mode":"acceptEdits","destination":"session"}`.
- For `python3 -c "print(7)"` the request had `"decision_reason":"This command requires approval","decision_reason_type":"other"` and no `blocked_path`.

On both routes the `assistant` event with the `tool_use` block comes before the request. No stream event says "waiting for permission". On the MCP route, the driver learns about the request only from the bus tool call.

Mapping: `PermissionRequest { id: tool_use_id (or request_id on the control route), tool: tool_name, input: input }` (PRD 6.1).

#### The answer

| Answer JSON | Tested result |
| --- | --- |
| `{"behavior":"allow","updatedInput":<the input of the request>}` | The action ran. Both routes. |
| `{"behavior":"allow"}` | The action ran with the original input. MCP route, 2.1.335. `updatedInput` is optional in this version. |
| `{"behavior":"allow","updatedInput":{"command":"touch changed.txt","description":"changed by the client"}}` | The CLI ran the changed command: `changed.txt` existed, `b.txt` did not. The agent is not told about the change. It saw a normal result and was confused by the next `ls`. Control route. |
| `{"behavior":"allow","updatedInput":{...},"updatedPermissions":[{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"python3:*"}],"behavior":"allow","destination":"session"}]}` | The action ran. The next `python3` command in the same process ran with no request. MCP route (long-lived process). |
| The same with `updatedPermissions` equal to the `permission_suggestions` of the request (`destination: "localSettings"`) | The action ran, and the next equal command ran with no request. The CLI wrote the rule to `.claude/settings.local.json` in the working directory of the agent. Control route. |
| `{"behavior":"deny","message":"The owner said no: wait for the review of PR 12."}` | The action did not run. The agent got the message. Both routes. |
| `{"behavior":"deny","message":"Stop now.","interrupt":true}` | The action did not run and the turn stopped. The agent did not get the message. Control route. |

The MCP tool returns the JSON as text: `{"content":[{"type":"text","text":"{\"behavior\":\"allow\",...}"}],"isError":false}`.

Members that the spike did not test: `toolUseID` and `decisionClassification` in the answer (the CLI binary names them), `updatedPermissions` of the types `replaceRules`, `removeRules`, `setMode`, `addDirectories`, `removeDirectories`, and the destinations `userSettings` and `projectSettings`. The spike did not test an answer that is not valid JSON.

What the agent and the stream see after an allow:

- The `user` event with the `tool_result` has `"tool_result_meta":[{"id":"toolu_...","permission_decision":{"decision":"accept","source":"user_temporary"}}]`. After a rule from `updatedPermissions` the source is `"user_permanent"` with `"reason_type":"rule"`. An action that the mode allowed has `"source":"config","reason_type":"mode"`.

What the agent and the stream see after a deny with a reason:

```json
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"The owner said no: wait for the review of PR 12.","is_error":true,"tool_use_id":"toolu_01NQffD1Y8Jet4cfEEQVcKaW"}]},"parent_tool_use_id":null,"session_id":"...","uuid":"...","timestamp":"...","tool_use_result":"Error: The owner said no: wait for the review of PR 12.","tool_result_meta":[{"id":"toolu_01NQffD1Y8Jet4cfEEQVcKaW","non_execution_kind":"permission-rule","permission_decision":{"decision":"reject","source":"user_reject"}}]}
```

- The content of the tool result is the exact `message`, with `is_error: true`. The agent repeated the text word for word in its reply. Thus a deny reason reaches the agent (PRD 4, F6).
- The turn continues. The `result` event has `"subtype":"success","is_error":false`, and `permission_denials` holds one entry: `{"tool_name":"Bash","tool_use_id":"toolu_...","tool_input":{"command":"touch b.txt","description":"..."}}`.
- No `system/permission_denied` event comes when the client denies. That event comes only when the CLI denies by itself.

What happens after a deny with `"interrupt":true`:

- The tool result is a fixed text: `The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed.` It has `"non_execution_kind":"user-rejected"`. The `message` of the answer is not in the stream.
- The turn ends immediately: `{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_tools","stop_reason":"tool_use",...}`. `permission_denials` holds the entry.
- In the test (one process per turn, stdin open), the process then exited with code 1 after stdin closed.
- This is a new `StopReason` case for the table of spike #3: `is_error:true`, `terminal_reason:"aborted_tools"`.

#### With no route: the CLI denies

`claude -p` with no `--permission-prompt-tool`, in the mode `default`: nobody can answer, so the CLI denies each action that needs a request. For each one it sends:

```json
{"type":"system","subtype":"permission_denied","tool_name":"Bash","tool_use_id":"toolu_011d2LymmQYrFL65iXGLH22N","message":"touch in '/private/tmp/agentrooms-spike7-2cbaf098/b.txt' needs approval. The path is inside the working directories for this session ('/private/tmp/agentrooms-spike7-2cbaf098'), and Claude Code asks before a shell command creates, changes or removes files there.","uuid":"...","session_id":"...","written_at":"2026-12-03T22:03:15.348Z"}
```

- A `Write` outside the working directory also had `"decision_reason_type":"workingDir","decision_reason":"Path is outside allowed working directories"`.
- The tool result holds the same message with `is_error: true`. For a `Write`: `Claude requested permissions to write to <path>, but you haven't granted it yet.`
- The `result` has `"subtype":"success"` and lists the three calls in `permission_denials`.
- The help text names `--permission-prompts none` for the same effect when a host is present. Not tested.

#### How long the CLI waits

Each test used the prompt "run `touch b.txt`" in the mode `default` and an allow answer after 330 s. One process per turn for the MCP routes, a long-lived process for the control route.

| Route | Settings | Result |
| --- | --- | --- |
| Control request | default | Completes. The answer went out 330.1 s after the request. The tool result came 0.7 s later and the turn ended with `success`. The CLI printed nothing while it waited. |
| MCP tool, stdio server | default | Completes. The tool result came 0.8 s after the answer. |
| MCP tool, stdio server | `"timeout": 900000` in the server entry of the MCP config | Completes. The setting does no harm on a stdio server. |
| MCP tool, Streamable HTTP, answer as one JSON body (the connection is silent while the tool waits) | default | Fails after 60 s. The tool result is `<tool_use_error>Error calling tool (Bash): The operation timed out.</tool_use_error>` with `is_error: true`. The action does not run. |
| The same | `"timeout": 900000` | Completes. The answer went out after 330 s on the silent connection, and the action ran. Thus the 60 s limit is a default of the CLI for the call, and the per-server `timeout` replaces it. |
| MCP tool, Streamable HTTP, answer as an SSE stream with a comment line each 15 s | default | Fails after 300 s. The tool result is `<tool_use_error>Error calling tool (Bash): MCP server "perm" tool "permission_prompt" sent no response or progress for 300s; aborting. If this server is configured in your MCP settings, set a per-server "timeout" (ms) to allow longer silent runs for just this server; otherwise set CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT (ms) globally (0 disables).</tool_use_error>` |
| MCP tool, Streamable HTTP, SSE stream with a `notifications/progress` message each 30 s | default | Completes. The server sent `{"jsonrpc":"2.0","method":"notifications/progress","params":{"progressToken":<the token of the request>,"progress":<n>,"message":"..."}}` as SSE `message` events. The 300 s limit counts the time with no progress, so each notification starts it again. |

What this means:

- A timeout is not a deny. The call is not in `permission_denials`, the turn continues, and the agent sees a tool error. The request that the user sees in the approvals tray is then stale: a later answer goes nowhere. The app must remove a request when its tool call ends.
- The control route and a stdio MCP server have no limit that a wait of 330 s reaches. The spike did not test a longer wait.
- The bus is a Streamable HTTP server (PRD 9). For the bus tool `permission_prompt`, the 60 s limit and the 300 s limit both apply with the default settings. Two settings each made the 330 s wait complete: `"timeout": <ms>` in the entry of the server in the `--mcp-config` file (tested with 900000), or progress notifications on an SSE answer (tested each 30 s). The first one is a hard limit for one call, so it must be longer than the longest wait that the app permits, and the app must still handle the timeout. The stdio proxy of PRD 9 (`agentrooms bus-proxy`) is a third candidate, because a stdio server had no limit in the test. The spike did not test the proxy.
- `MCP_TOOL_TIMEOUT` and `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT` are environment variables that the CLI names. Not tested. The text in the CLI binary says about the per-server `timeout`: "Hard wall-clock limit per call; progress notifications do not extend it."

#### Permission modes and the presets (PRD 6.4)

`--permission-mode` accepts `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk`, `plan` (the list in `--help`) and also `default`. `manual` is an alias: a process that started with `--permission-mode manual` reported the mode `default`. A value that is not in the list stops the process: `error: option '--permission-mode <mode>' argument 'nonsense' is invalid.`, exit code 1. `system/init` reports the mode in `permissionMode`.

The prompts asked for these actions, one tool call each. "Request" means that the permission request reached the client. Each request got an allow answer.

| Action | No flag (`default`) | `acceptEdits` | `bypassPermissions` | `auto` |
| --- | --- | --- | --- | --- |
| `Write` of `a.txt` in the working directory | Request | No request | No request | No request |
| `Bash`: `touch b.txt` (working directory) | Request | **No request** | No request | No request |
| `Bash`: `rm a.txt` (working directory) | Not tested | **No request** | Not tested | No request |
| `Bash`: `python3 -c "print(7)"` | Request | Request | No request | No request |
| `Bash`: `touch <outside dir>/t.txt` | Not tested | Request | Not tested | No request |
| `Write` of `<outside dir>/c.txt` | Request | Request | No request | No request |
| `Bash`: `ls` | No request | Not tested | Not tested | Not tested |
| A tool of an attached MCP server (`mcp__room-test__echo`) | Request | Not tested | Not tested | Not tested |

The result for the three presets:

| Preset (PRD 6.4) | Exact flags | Tested behaviour |
| --- | --- | --- |
| Ask | No `--permission-mode` flag, or `--permission-mode default`. And a route: `--permission-prompt-tool mcp__<server>__<tool>` or `--permission-prompt-tool stdio`. | A file write in the working directory, a file write outside it, `touch b.txt`, `python3 -c "print(7)"` and an MCP tool call each caused a request. `ls` caused no request. Without the route, each of these actions is denied and nobody is asked. |
| Edit in worktree | `--permission-mode acceptEdits` and the same route | A file write in the working directory caused no request. A file write outside it caused a request. `python3 -c "print(7)"` and `touch <outside dir>/t.txt` caused a request. `touch b.txt` and `rm a.txt` in the working directory caused **no** request. |
| Full auto | `--permission-mode bypassPermissions` | A file write in and outside the working directory and `touch b.txt` caused no request. `system/init` reported `"permissionMode":"bypassPermissions"`. Not tested: `--dangerously-skip-permissions`, which the vendor page calls equivalent. |

Facts for the decision on the default preset (#22). The spike does not decide it.

- **Ask is usable only with a route.** In a headless run nothing asks by itself. The driver must pass `--permission-prompt-tool` in the Ask and Edit presets.
- **Ask also asks for the bus tools.** A call of `mcp__room-test__echo` caused a request in the mode `default`. With `--allowedTools mcp__room-test__whoami`, the call of `whoami` caused no request. Thus the driver must pass `--allowedTools` with the bus tools in the Ask and Edit presets, or each `send` waits for the user. The spike tested a name of one tool. It did not test a name of a server alone (`mcp__<server>`).
- **Edit in worktree is wider than the PRD text.** The mode limits file edits to the working directory, as the preset requires: a `Write` outside caused a request. But it also lets the agent create and delete files in the working directory with shell commands, with no request. The vendor page lists `mkdir`, `touch`, `rm`, `rmdir`, `mv`, `cp` and `sed` for paths in the working directory and in `additionalDirectories`, and says that writes to protected paths (`.git`, `.claude`, shell startup files) still prompt. The spike tested `touch` and `rm` only.
- **The working directory is the directory where the process starts**, with symlinks resolved, and each `--add-dir` directory (vendor page; `--add-dir` not tested). With a git worktree for each agent (PRD 5), this is the worktree.
- **Full auto asks nothing in the tests.** The vendor page says that this mode still prompts or denies for some actions (removals of critical paths, explicit ask rules). Not tested. A process in `--restricted` refuses this mode.
- **`auto` is a fourth candidate.** A classifier model decides. In the test it allowed all six harmless actions with no request, and the `result` listed usage for two models. The spike did not test an action that the classifier refuses, or where such a request goes.
- **`dontAsk` never asks.** With `--permission-mode dontAsk --allowedTools mcp__room-test__echo` and a route attached: `echo` ran, `whoami` and `touch b.txt` were denied, and no request reached the client. The tool result is `Permission to use mcp__room-test__whoami has been denied because Claude Code is running in don't ask mode. ...`. The calls are in `permission_denials`. No `system/permission_denied` event came.
- **`plan` asks through the same route.** The agent wrote a plan and called `ExitPlanMode`. That call arrived as a permission request with `tool_name: "ExitPlanMode"` and the plan text in `input.plan`. After the allow answer, the agent did the steps, and each one caused a request as in `default`. The CLI wrote the plan file to `~/.claude/plans/`, which is outside the working directory.
- **`--restricted` exists** in 2.1.335 (`--help` shows it). Tested with a route attached: a `Write` in the working directory caused a request and ran. `Bash` was not available: `Error: No such tool available: Bash. Bash is disabled for this session, in subagents as well as here.` A `Write` outside the working directory was refused with no request: `<path> is outside <working directory>; --restricted confines the file tools to the working directory.` A control request `set_permission_mode` to `bypassPermissions` was refused: `"error_code":"bypass_restricted"`. This confirms the vibe-code notes, with one difference: vibe-code saw a `touch` that was denied and an `ls` that ran, and here `Bash` did not exist at all.

#### The mode on `--resume` and on a live session

- **Resume.** Turn 1 ran with `--permission-mode acceptEdits`: `system/init` reported `acceptEdits`, and a `Write` caused no request. Turn 2 was a new process with `--resume <id>` and no mode flag: `system/init` reported `"permissionMode":"default"`, and a `Write` caused a request. Thus the mode is a property of the process. The driver must pass it on each start.
- **A session rule on resume.** Turn 1 answered with `updatedPermissions` (`destination: "session"`). Turn 2, a new process with `--resume`, asked again for the same command. A session rule does not live longer than the process.
- **Live change.** On a long-lived process, between two turns:

  ```json
  {"type":"control_request","request_id":"spike7-mode-1","request":{"subtype":"set_permission_mode","mode":"acceptEdits"}}
  {"type":"control_response","response":{"subtype":"success","request_id":"spike7-mode-1","response":{"mode":"acceptEdits"}}}
  {"type":"system","subtype":"status","status":null,"permissionMode":"acceptEdits","uuid":"...","session_id":"...","written_at":"..."}
  ```

  The next turn reported `"permissionMode":"acceptEdits"` in `system/init`, and a `Write` caused no request, where the turn before caused one.
- **Live change to bypass.** On a process that started with `--allow-dangerously-skip-permissions`, `set_permission_mode` with `bypassPermissions` succeeded, and the next turn ran `python3` with no request. Without that flag the CLI refused: `{"type":"control_response","response":{"subtype":"error","request_id":"m1","error":"Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions","error_code":"bypass_not_launched"}}`. A process that started with `--permission-mode bypassPermissions` accepted a change to `default`.
- The control requests need stdin open. They work on a process with `--permission-prompt-tool stdio` and also on one with no such flag. The spike did not send `set_permission_mode` on a process with the MCP route, and did not send it in the middle of a turn.
- With one process per turn, "live" has no meaning: the driver changes the flag on the next start.

#### Input to #19: the two process models

| Subject | One process per turn (`claude -p`, stdin closed after the prompt) | One long-lived process |
| --- | --- | --- |
| Round trip by the MCP tool | Works: allow, deny with a reason, 330 s wait on a stdio server | Works: 3 turns on one process |
| Round trip by control requests | Does not work with stdin closed. Works when the process has `--input-format stream-json` and the driver keeps stdin open until `result`. | Works: allow, deny with a reason, 330 s wait |
| Mode | The flag on each start. A change takes effect on the next turn. | The flag at the start, then `set_permission_mode` between turns |
| "Always allow" rule (`destination: "session"`) | Lost at the end of each turn. The app must keep the rule and apply it again. | Lives as long as the process. Lost on a restart with `--resume`. The app must also keep it. |
| Deny with `interrupt: true` | The turn ends, exit code 1 | Not tested |

Both models can do the permission round trip. The MCP route is the only one that works with stdin closed, and it puts the wait on the bus HTTP server, where the limits of "How long the CLI waits" apply. The control route needs stdin open in both models and had no limit in the test.

#### Not tested

- Two or more requests that wait at the same time (parallel tool calls), and a request from a subagent.
- A request that is pending when the turn is interrupted or the process is killed, and `control_cancel_request`.
- A wait longer than 330 s. The variables `MCP_TOOL_TIMEOUT`, `CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT` and `MCP_TIMEOUT`.
- `--permission-prompts none`, `--dangerously-skip-permissions`, `--add-dir`, `--disallowedTools`, `--tools`.
- The `Edit` and `NotebookEdit` tools. Each file edit of the spike was a `Write` of a new file.
- Protected paths (`.git`, `.claude`) in `acceptEdits` and `bypassPermissions`.
- A refusal by the classifier in `auto`.
- An MCP tool that is marked as "requires user interaction". The vendor page says that the permission tool cannot approve such a tool.
- Isolation from the settings files of the user (`--setting-sources`, `--settings`).
- A larger model. Each turn used `haiku`.

#### "Known from vibe-code", checked on 2.1.335

| Bullet | Result |
| --- | --- |
| No permission round trip in vibe-code | Now tested on two routes. |
| Modes `plan`, `bypassPermissions`, `dontAsk` | Each exists and was tested. See above. |
| `dontAsk` denies and does not ask | Confirmed, also with a route attached. |
| `--allowedTools` | Confirmed for an MCP tool name: `mcp__<server>__<tool>`. `--tools` not tested. |
| `--restricted` | Exists. Confines the file tools and refuses bypass, as vibe-code says. It removes `Bash`. The settings-file part was not tested. |
| `permission_denials` in the `result` | Confirmed. Each entry is `{"tool_name","tool_use_id","tool_input"}`. A deny by the client and a deny by the CLI are both listed. A timeout of the permission tool is not listed. |
| Plan mode adds its own system prompt | Not checked. The agent said that plan mode was active and called `ExitPlanMode`. |

#### Fixtures

`spikes/fixtures/claude-2.1.335/permissions/` holds eleven recorded cases, each with the stdout lines of the CLI, the stdin lines of the spike, the permission requests with the answers, and the argument lists. `README.md` in that directory lists the cases and what was replaced.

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
