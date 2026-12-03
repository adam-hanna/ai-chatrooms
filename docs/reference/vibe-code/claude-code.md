# How vibe-code drives Claude Code: findings for Agent Rooms

> Source: [vibe-code](https://github.com/adam-hanna/vibe-code) (MIT, same owner), commit `1cf7236` (20 Nov 2026). Date of study: 3 Dec 2026. These findings are evidence to confirm in M0. They are not tested facts for this app.

vibe-code drives Claude Code only as one process per turn (`claude -p`, prompt on stdin, `--output-format stream-json`), and cancels by SIGKILL of that one child. It never holds a long-lived `--input-format stream-json` session, never steers a running turn, and has no interactive permission round trip, so those three still need spikes.

All citation paths are relative to the vibe-code repo root. The clone is shallow (one commit, `1cf7236`, Fri Nov 20 2026), so every file's "last touched" date is that date and per-file currency cannot be told from history. Nothing in the repo was run or modified.

Each section separates three things: what the code does, what comments or docs say was learned the hard way (quoted), and what the project does not do or has no evidence for.

## 1. Process and protocol

**What the code does**
- **One process per turn.** `run()` spawns with `stdio: ['pipe','pipe','pipe']`, writes the prompt to stdin and closes it (`src/proc.ts:342-348`, `488-489`). No shell is used unless the binary is a Windows `.cmd`.
- **Run-turn argv** (`src/claude.ts:159-207`), in this order:
  ```
  claude -p --output-format stream-json --verbose --permission-mode <plan|bypassPermissions>
    [--append-system-prompt <PLAN_MODE_NOTE>]            # only when mode is plan
    (--session-id <uuid> | --resume <uuid> | --resume <parent> --fork-session --session-id <child>)
    [--model <m>] --effort <low|medium|high|xhigh|max>
    [--json-schema '<inline JSON>']
    [--settings <file>]                                   # the PATH-repair hook, when needed
    --strict-mcp-config [--mcp-config <file>]
    [--tools Read Glob Grep Bash WebSearch WebFetch]      # variadic, last
  ```
- **Pilot (chat) argv** (`src/pilotchat.ts:217-259`):
  ```
  claude -p --output-format stream-json --verbose --include-partial-messages
    [--restricted] --strict-mcp-config --permission-mode <dontAsk|bypassPermissions>
    --system-prompt <text> (--session-id|--resume) <uuid>
    [--add-dir <dirs...>] [--allowedTools Read Glob Grep Edit Write Bash(<cmd>:*) ...]
    [--model <m>] [--effort <e>] [--tools Read Glob Grep Edit Write Bash]
  ```
- **Events parsed.** Run turns keep only the last `type:"result"` event and the `message.usage` of the last `type:"assistant"` event (`src/claude.ts:443-469`). The live heartbeat reads `assistant` content blocks (`text`, `tool_use`) and `result` (`src/progress.ts:210-250`). The pilot reads `stream_event` -> `content_block_delta` -> `text_delta` for streaming (`src/pilotchat.ts:272-290`).
- **Result fields read:** `is_error`, `subtype`, `api_error_status`, `result`, `total_cost_usd`, `session_id`, `permission_denials`, `num_turns`, `usage.*`, `modelUsage.*.contextWindow` (`src/claude.ts:276-326`).
- **Session ID.** The caller mints a `randomUUID()` up front (`src/slots.ts:190`, `371`) and passes it as `--session-id`. The `session_id` on the result envelope then overrides it: "The CLI's id wins over ours. It is the one that will resume." (`src/pilotchat.ts:378-380`).
- **Failure is judged by the envelope, not the exit code.** A non-zero exit with a complete successful result is warned about and accepted (`src/claude.ts:111-117`, `299-308`).

**Learned the hard way (quoted)**
- "stream-json rather than json: the aggregate `usage` on the result envelope sums every API request in the turn, so it cannot measure live context." (`src/claude.ts:156-158`)
- "`--verbose` is required alongside it under `-p`." (`src/preflight.ts:365`)
- "Claude emits one `assistant` event per content block, each repeating the whole message's usage, so counting every event triples a message carrying text plus two tool_use blocks." (`src/progress.ts:74-76`) - dedupe by `message.id`.
- "`readDelta` yields **every** assistant block in a turn ... while `result.result` is only the final message." Reading only the result silently dropped mid-turn content (`docs/agents/pilot.md:286-292`).
- "`--json-schema` makes Claude return JSON in `result`, but a fenced code block occasionally survives." (`src/claude.ts:566-568`)
- Windows only: a real `.exe` is preferred over a `.cmd` shim, and `windowsHide` is needed to stop console windows flashing (`src/proc.ts:38-46`, `68-81`).

**Not done / no evidence**
- The recorded stream also carries `system/init`, `system/hook_started`, `system/hook_response`, `user` (tool_result), `rate_limit_event`, and `structured_output` on the result (`tests/fixtures/cli/claude-2.1.307/stdout.jsonl`). vibe parses none of these.
- `init` advertises `capabilities` such as `interrupt_receipt_v1` and `interrupt_send_now_v1`, plus `messaging_socket_path`. vibe uses none of them.

## 2. Resume and session listing

**What the code does**
- Resume is `--resume <session-uuid>`; fork is `--resume <parent> --fork-session --session-id <child>` (`src/claude.ts:189-193`).
- `--continue` is never used, and no Claude transcript files are listed or scanned. Session ids live in vibe's own `state.json`.
- A session that died mid-turn is resumed, not re-created (`src/orchestrator.ts:5172-5186`).

**Learned the hard way (quoted)**
- "`claude --session-id X` spends X on *attempt*" (`src/slots.ts:35-41`). Re-issuing the same id after a killed first turn failed "with 'Session ID ... is already in use' every time, forever" (`src/claude.ts:64-71`). Recovery is `--resume <that id>`.
- "`--fork-session` copies at session creation rather than at turn completion", so a fork whose first turn died has already happened; resume the child and do not fork again (`src/orchestrator.ts:5179-5183`).
- "#74 measured that even a HARD-KILLED session resumes cleanly and carries its work" (`src/claude.ts:392-394`).
- A rate-limited turn leaves the session usable, because the error comes from a complete result envelope (`src/claude.ts:388-394`).
- The pilot's session id must be stored with the conversation, not in UI memory; otherwise a relaunch "forgot the session, so the pilot answered the next message from nothing" (`docs/agents/pilot.md:502-505`).
- Two turns must never resume one session concurrently; the host refuses a second turn per chat (`src/serve.ts:1001-1014`).

**Not done / no evidence**
- No comment or test says anything about cwd having to match on resume. Turns can run in a worktree while the handoff turn runs in `state.targetDir` (`src/context.ts:351`), but nothing records whether a cross-cwd resume works.

## 3. System prompt and standing instructions

**What the code does**
- Run turns: `--append-system-prompt` only under plan mode, carrying a short fixed note (`src/claude.ts:134-140`, `185`). Everything else goes in the user prompt.
- The person's standing instructions are prepended to the stdin prompt on every turn, so they survive resume, fork and rotation (`src/prompts.ts:2401-2418`; `src/claude.ts:239`).
- Pilot: `--system-prompt` (replace), passed in argv (`src/pilotchat.ts:236-237`).
- `--json-schema` is inline JSON in argv (`src/claude.ts:196`).

**Learned the hard way (quoted)**
- "Passing the prompt via stdin rather than argv is load-bearing: Claude's variadic flags such as --tools and --allowedTools otherwise swallow a positional prompt argument." (`src/proc.ts:317-319`). Variadic flags (`--tools`, `--mcp-config`, `--add-dir`, `--allowedTools`) must be last or followed by another flag (`src/claude.ts:201-207`).
- "Stdin also avoids the command-line length limits a long brief would hit on some platforms." (`docs/design-notes.md:48`)
- Plan mode injects its own system prompt. A planner "spent its last two minutes - of ten - on `Write C:\Users\Adam\.claude\plans\...`, with context going 255k to 306k" (`src/claude.ts:175-181`). Hence the appended note.
- "`--append-system-prompt`, never `--system-prompt`: replacing it would drop whatever else the CLI relies on being told" (`src/claude.ts:183-184`). The pilot replaces deliberately, because the default prompt describes a coding agent (`src/pilotchat.ts:98-105`).

**Not done / no evidence**
- The pilot's full system prompt travels in argv; no length problem is recorded and no file-based system prompt flag is used. Argv limits for a large system prompt are untested here.

## 4. MCP

**What the code does**
- Every Claude child gets `--strict-mcp-config`. A granted server is re-supplied with `--mcp-config <file>`, where the file is `{"mcpServers": {...}}`, mode 0600, in its own temp dir, deleted after the child exits (`src/mcp.ts:243-257`; `src/claude.ts:254-258`).
- Definitions are copied verbatim from `~/.claude.json` (per-project, then top level) and `.mcp.json` (`src/mcp.ts:177-193`). The transport is whatever the user's definition says.
- `src/mcp.ts` is not an MCP server. vibe hosts none.
- claude.ai connectors (names starting `claude.ai `) are refused as grants (`src/mcp.ts:122-124`, `212-217`).

**Learned the hard way (quoted)**
- Before this, every role "could reach every server the person had configured for themselves: a mailbox, a calendar, a GitHub token" (`src/mcp.ts:14-18`).
- Config goes in a file, not inline, because "server definitions routinely carry secrets in `env`, and argv is readable by anyone who can list processes" (`src/mcp.ts:238-241`).
- `scripts/verify-mcp-closure.mjs` is a hand-run, real-CLI proof using a marker server that writes a file on launch, with a non-strict control (`:1-18`, `:150-210`).

**Not done / no evidence**
- No app-hosted MCP server, no HTTP/SSE transport of its own, no `mcp__server__tool` names in `--allowedTools`, and nothing about MCP tool permissions under `dontAsk`.
- The pilot's custom tools avoid MCP entirely: they are declared in the system prompt and the model replies with a fenced `vibe-tool` JSON block parsed by the app (`docs/agents/pilot.md:266-270`).

## 5. Permissions

**What the code does**
- Run seats use `plan` for read-only roles and `bypassPermissions` for the implementer (`src/roles.ts:790-792`). Read-only seats get `--tools Read Glob Grep Bash WebSearch WebFetch` (`src/roles.ts:94-101`); the implementer passes no `--tools`.
- Pilot, non-YOLO: `--restricted`, `--permission-mode dontAsk`, `--allowedTools Read Glob Grep Edit Write Bash(<cmd>:*)...`, `--tools Read Glob Grep Edit Write Bash`, `--add-dir` (`src/pilotchat.ts:232-257`).
- Pilot, YOLO: `bypassPermissions`, no `--restricted`, no `--tools`.
- `permission_denials` is read off the result and returned (`src/claude.ts:296`, `321`).

**Learned the hard way (quoted)**
- Under `dontAsk`, any other command "is **denied by the CLI** rather than prompted, because a `-p` turn has nobody to ask" (`src/pilotchat.ts:62-66`).
- "`--restricted` refuses `bypassPermissions`" (`src/pilotchat.ts:230-231`). It also "ignores user, project and local settings" and confines file tools to cwd plus `--add-dir` (`docs/agents/pilot.md:622-625`).
- "Measured against the real CLI: a `Write` inside the repository and a safe-listed `ls` ran, a `touch` was denied, and a `Write` to the home directory was refused." (`docs/agents/pilot.md:579-581`)
- cwd is a permission boundary under `--restricted`: spawned in a home directory, the pilot's `Glob` "timed out at 20s on every search" (`src/serve.ts:1032-1038`).
- `--tools` is an allow-list that also excludes tools future releases add (`docs/agents/pilot.md:620-621`).

**Not done / no evidence**
- No `--permission-prompt-tool`, `--disallowedTools`, `--dangerously-skip-permissions` or `can_use_tool` control handling anywhere in `src/` or `app/src-tauri/src` (grep).
- No interactive approval round trip with the CLI. Approval happens outside it: the model proposes a `vibe-tool` block, a person presses a card, and the app runs the command itself.
- I cannot confirm `--restricted` from general knowledge. The repo treats it as real and checks that `claude --help` declares it (`src/cliversions.ts:202`). Check your installed version's help first.

## 6. Interrupt and cancel

**What the code does**
- `child.kill('SIGKILL')` on the single child PID, on three paths: run cancel latch, per-turn `AbortSignal` (pilot stop), and timeout (`src/proc.ts:413-436`, `460-477`).
- The agent child is not spawned `detached`, and no process group is signalled for it.
- The promise is rejected immediately with a `Cancelled` class, not left to `close`. The cancel latch stops any further agent child from starting (`src/cancel.ts:41-48`).
- Partial stdout of a killed turn is discarded (`src/proc.ts:449-459`).
- Afterwards the session is treated as "registered, never returned" and the next turn uses `--resume` (see section 2).

**Learned the hard way (quoted)**
- Stop must be routed to the process that owns the child: the pilot stop button went to the wrong backend, the refusal was swallowed, and "the child ran to completion" (`docs/agents/pilot.md:321-327`).
- A killed turn's usage is unrecoverable: "Claude's timed-out stream has no `result` envelope" (`src/proc.ts:449-456`).
- Stale kill handles must be unregistered: "a kill aimed at a pid the OS may have handed to somebody else" (`src/proc.ts:398-400`).
- On Windows an outside kill shows as an exit code with no signal (`src/proc.ts:226-233`).

**Not done / no evidence**
- No graceful interrupt (SIGINT, stream-json `interrupt` control request).
- Nothing on whether Claude's own children (Bash tool processes, MCP servers, subagents) die with a SIGKILLed parent. Process-group kills exist only for user commands and verification gates (`docs/agents/pilot.md:54`, `docs/agents/loop.md:701-702`).
- No measurement of what a resumed session contains after a mid-tool-call kill, beyond "resumes cleanly and carries its work".

## 7. Steering

Never. Stdin is closed right after the prompt is written (`src/proc.ts:488-489`), and the host refuses a second message while a reply is in flight (`src/serve.ts:1001-1014`). The only use of `--input-format stream-json` is the model-listing probe in section 8, which sends no user message.

## 8. Model and effort

**What the code does**
- Model: `--model <value>`, omitted when the value is `default` (`src/modelflag.ts:15-20`).
- Effort: `--effort <low|medium|high|xhigh|max>`, passed straight through with no mapping (`src/types.ts:6`, `src/claude.ts:195`). The pilot omits the flag for "default" (`src/pilotchat.ts:254`).
- Model list: asked of the CLI with no turn spent (`src/models.ts:121-153`):
  ```
  claude -p --input-format stream-json --output-format stream-json --verbose --strict-mcp-config
  stdin: {"type":"control_request","request_id":"vibe-models","request":{"subtype":"initialize"}}\n
  ```
  The parser takes the first stdout line containing `control_response` and reads `response.response.models[]` with `value`, `displayName`, `description`, `resolvedModel`. It runs in `tmpdir()` so a repository's settings cannot influence it.

**Learned the hard way (quoted)**
- "No user message is sent and stdin is closed after the request, so the process answers and exits without a turn: measured at 2.5s, exit 0, no `result`." (`src/models.ts:22-26`)
- "**Neither is a promised interface**, which is why both parsers fail closed" and "there is **no fallback list in this file**" (`src/models.ts:30-35`). Hardcoded lists aged badly (`src/models.ts:12-18`).
- The context window is never derived from a model name; it is read from `modelUsage.*.contextWindow` (`docs/design-notes.md:7`, `19`).

**Not done / no evidence**
- No changing model or effort mid-session via control request; both are per-invocation flags. No fallback-model flag. `init` reports `per_turn_effort_active: true`, which is unused.
- In the 2.1.307 fixture, argv asked for `--model haiku` and `init.model` is `claude-haiku-5-5`, yet the assistant message and `modelUsage` name `claude-sonnet-5-5`. vibe does not comment on this; do not assume `init.model` is the model that answers.

## 9. Context and compaction

**What the code does**
- Occupancy is `input_tokens + cache_read_input_tokens + cache_creation_input_tokens` of the last assistant message, divided by the maximum `modelUsage[*].contextWindow` on the result (`src/claude.ts:542-563`, `480-496`).
- Turn spend is the result's aggregate `usage` (`src/claude.ts:348-364`).
- Compaction is vibe's own session rotation (`src/context.ts:295-477`): when the ratio reaches `context.compactAboveRatio`, it resumes the old session with a handoff prompt (`plan` mode, `--tools Read`, effort `low`), mints a new session id, and seeds the next turn with the briefing.
- The window is only known after a result, so the first turn's denominator is seeded from an earlier run's measurement for the same model name (`src/context.ts:117-178`).

**Learned the hard way (quoted)**
- "`/compact` is a Claude Code CLI command, not a model instruction: piped into `claude -p` it is received as an ordinary user turn and does nothing." (`src/context.ts:39-41`; settled in `AGENTS.md:490-491`)
- The envelope's usage "on a 28-iteration agentic turn its `cache_read_input_tokens` is a sum of 28 prompt reads and overstates context by more than an order of magnitude ... Cache reads count toward it: cached tokens still fill the window." (`src/claude.ts:535-540`)
- A ratio measured under one model is unknown under another; "replaying a session recorded against a 1M window into a 200k one is exactly the request that fails" (`src/context.ts:329-333`).

**Not done / no evidence**
- No detection of the CLI's own auto-compaction (no `compact_boundary` handling) and no settings to disable it. No mid-turn context-limit handling.

## 10. Auth, environment and rate limits

**What the code does**
- **Install detection:** `VIBE_CLAUDE_BIN`, then a settings path, then `which claude`, then fallbacks including `~/.local/bin/claude` and `/usr/local/bin/claude` (`src/claude.ts:16-33`; `src/proc.ts:48-117`).
- **Version:** `claude --version`, parsed by regex (`src/cliversions.ts:60-68`). The fixture's output is `2.1.307 (Claude Code)`.
- **Install method:** native if the realpath is under `~/.local/share/claude/versions/<v>`, npm if under `node_modules/@anthropic-ai/claude-code` (`src/cliversions.ts:94-105`).
- **Capability check:** parses `claude --help` and refuses a run if a flag it passes is not declared (`src/cliversions.ts:193-218`, `266-316`).
- **Env:** the child gets `process.env` minus `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`. In API mode, `ANTHROPIC_API_KEY` is set from the keychain or inherited env (`src/auth.ts:54-57`, `108-128`). Held keys are redacted from all child output (`src/proc.ts:16-19`).
- **Rate limits:** on an error result, a regex over `api_error_status`, result text and stderr: `/usage limit reached|rate.?limit|429|too many requests|quota exceeded|limit will reset/i`. The reset time is the first 10-digit epoch or ISO timestamp in that text (`src/claude.ts:406-432`).
- **Wait policy:** sleep until reset plus 60 s, or 15 min if no reset is given, capped by `budget.maxWaitMinutes` (default 360), then retry on the same session (`src/orchestrator.ts:5394-5474`).
- **Hooks and settings:** a `--settings <file>` registers a `SessionStart` hook that writes `export PATH=...` to `$CLAUDE_ENV_FILE` (`src/adapters/claude-adapter.ts:118-176`, `251-294`).

**Learned the hard way (quoted)**
- "both CLIs prefer a key to a login when one is set (measured: `claude` says so in a warning ...)", so a stray key bills the user (`src/auth.ts:14-19`).
- "`--settings` `env` passes arbitrary variables through but silently drops `PATH`, so PATH repair must go through `CLAUDE_ENV_FILE`." (`src/adapters/claude-adapter.ts:46-47`)
- "`SessionStart` fires under `claude -p` and again on `--resume` (`source` is `"startup"` then `"resume"`)" (`src/adapters/claude-adapter.ts:51-53`).
- "A failing hook is completely silent: empty stderr, `is_error: false`, `subtype: "success"`, exit 0." (`src/adapters/claude-adapter.ts:57-59`)
- Hooks and Bash tool calls are different processes; only Bash gets the `CLAUDE_ENV_FILE` preamble (`src/adapters/claude-adapter.ts:181-184`).
- "A minute of slack: resuming exactly on the boundary tends to fail again." (`src/orchestrator.ts:5468`)
- Chat and run turns draw on the same subscription window; this is "named rather than solved" (`docs/agents/pilot.md:230-237`).

**Not done / no evidence**
- No login check. Auth is not probed; a logged-out CLI surfaces as a failed first turn. `init.apiKeySource` (fixture value `"none"`) is not read.
- `rate_limit_event` is in every recorded stream and is not parsed. Its shape in the fixture:
  ```
  {"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1792802400,
   "rateLimitType":"five_hour","overageStatus":"rejected","isUsingOverage":false,
   "unifiedWindows":{"five_hour":{"utilization":0.02,"resetsAt":1792802400},
                     "seven_day":{"utilization":0.5,"resetsAt":1793034000}}}}
  ```
  It looks like a better source than regex, but vibe gives no evidence of its behaviour at or near the limit.
- No `--bare`, no `--setting-sources`, and no `CLAUDE_CODE_*` variables set or stripped (grep). Nested-session variables are not handled.
- Run turns do load user settings and hooks: the fixture shows three `SessionStart:startup` hooks firing, and `init.memory_paths` is populated. Nothing addresses `CLAUDE.md` loading.
- The `CLAUDE_CONFIG_DIR` isolation in `scripts/verify-mcp-closure.mjs:150-164` copies `.credentials.json`. The fixtures were recorded on Linux (`/home/adamhanna`). Nothing here covers macOS, where credentials may live in the Keychain rather than that file; that matters for a macOS-first app.

## 11. Version sensitivity

- `TESTED_CLI_VERSIONS.claude = '2.1.307'` (`src/config.ts:73-76`). The comment above it still says 2.1.303 was measured, so that comment is stale.
- Fixtures exist for 2.1.294, 2.1.303 and 2.1.307.
- Policy: "Tested, deliberately not a floor and not a ceiling." A mismatch warns and continues; refusal happens only when `--help` lacks a flag a run passes (`src/cliversions.ts:17-31`). `tests/cli-flags-source.test.ts` pins the required-flag list to the adapter source.
- The only observed difference across the three fixtures is that `system/init` gained `additional_directories` and `original_cwd` between 2.1.294 and 2.1.303. The `result` key set is identical.
- No Claude version is special-cased in code. The only version-keyed measurements are for Codex.
- The parsers ignore unknown event types by design: "there is no recorded Claude vocabulary to hold one to" (`src/progress.ts:342-343`).

## 12. Testing

- **Injected exec.** `claudeTurn(options, exec = run)` and `pilotChat(options, exec = run)` take a `RunFn`, and tests pass a fake that returns canned stdout (`src/claude.ts:142-145`; `src/pilotchat.ts:324-327`). Argv builders are pure, exported functions.
- **Recorded fixtures.** `scripts/record-cli-fixtures.mjs` is run by hand once per CLI bump. It spawns one real haiku turn and saves raw stdout plus `meta.json` (version, date, argv). `tests/cli-fixtures-contract.test.ts` replays every fixture line by line through the real parsers and fails if the tested version has no fixture (`:15-30`, `:62-68`).
- **Process plumbing** (kill, timeout, line draining) is tested with `process.execPath -e '...'` stand-ins; `VIBE_CLAUDE_BIN` is pointed at node (`tests/pilot-chat.test.ts:23`, `tests/pilot-stop.test.ts:98`, `tests/cancel-turn.test.ts:54`).
- **Loop-level tests** inject whole turn functions and pin prompt sequences (`tests/fixtures/claude-reviewer-session/default-table.json`, `tests/helpers/loop-harness.js`).
- **Real-CLI checks** are hand-run scripts outside `npm test` (`scripts/verify-mcp-closure.mjs`). The suite never calls a real agent.

## Subscription login

The owner's requirement for Agent Rooms is that agents run on the user's subscription login, not API keys. vibe-code defaults to exactly that, and its whole mechanism is one thing: remove the API-key variables from the child's environment and let the CLI use its own stored login. It never verifies which route a turn actually used.

**How the two routes are distinguished**
- One setting per vendor, `auth.anthropic`: `"subscription"` (default) or `"api"` (`src/auth.ts:43-51`, `66-82`; `docs/configuration.md:31`).
- It is machine-only. A committed project config that sets `auth` is refused, because "which account pays is a fact about one person" (`src/auth.ts:27-29`, `85-91`).
- The route is re-read on every spawn, and an unreadable settings file falls back to subscription: "the safe direction is the login, which bills nothing" (`src/auth.ts:93-102`).
- One function, `agentEnv('claude')`, builds the environment of every `claude` child: run turns, preflight probes, the model listing and the pilot (`src/claude.ts:243`, `src/pilotchat.ts:337`, `src/models.ts:133`; `docs/agents/pilot.md:410-412`).

**Exactly which variables, and why**
- Subscription: the child gets a copy of `process.env` with `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` deleted. Nothing is set, and nothing else is touched (`src/auth.ts:54-57`, `111-117`; pinned by `tests/auth.test.ts:49-60`).
- API: both are deleted, then `ANTHROPIC_API_KEY` is set from the app's keychain key, else from the parent's own `ANTHROPIC_API_KEY`. With neither, the spawn is refused, "because the alternative is a child that quietly falls back to the login" (`src/auth.ts:20-25`, `118-127`).
- Why strip: "both CLIs prefer a key to a login when one is set (measured: `claude` says so in a warning ...) - so a key lying in somebody's shell would otherwise bill them under a setting that says nothing is billed" (`src/auth.ts:14-19`; same measurement at `docs/agents/pilot.md:413-416`).
- The keychain key is read only by Rust, handed to the Node host on stdin behind a per-spawn secret, held in memory, and redacted from all child output (`src/auth.ts:31-40`; `src/heldkeys.ts:17-39`, `49-55`; `app/src-tauri/src/keys.rs:20-29`). This matters only for the API route.

**Evidence of which route a turn used**
- vibe reads none. `init.apiKeySource` is not parsed anywhere in `src/` (grep).
- The fixtures, which were recorded on a subscription login, do show candidate signals. They are observations from three recorded turns, not behaviour the repo documents:
  - `system/init` has `"apiKeySource":"none"` in all three (`tests/fixtures/cli/claude-2.1.294|303|307/stdout.jsonl`).
  - A `rate_limit_event` is present with `rateLimitType: "five_hour"`, `unifiedWindows.five_hour` and `seven_day`, `overageStatus: "rejected"`, `isUsingOverage: false`.
  - `modelUsage.<model>` has `provider: "firstParty"` and `costBasis: "list"`.
- `total_cost_usd` is not a route signal. It is non-zero on subscription turns (0.0277 to 0.0318 in the fixtures), and the docs call it "API-equivalent dollars ... On a subscription this is not a bill; it is a measure of work volume" (`docs/configuration.md:252`; `docs/design-notes.md:13`). The pilot therefore refuses to show a money figure on subscription (`src/pilotchat.ts:79-84`, `170-176`).
- There is no fixture of an API-key turn, so what `apiKeySource` reads on that route is not in the repo.

**What can silently switch a turn to API billing, or break the login**
- The only switch the repo documents is an inherited `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`, closed by the strip above.
- Not handled: other credential or provider variables (for example Bedrock or Vertex selectors, `ANTHROPIC_BASE_URL`, an OAuth token variable), an `apiKeyHelper` or `env` block in the user's Claude settings files, and overage or extra-usage billing on the subscription itself. None appears in `src/` (grep). Run turns do load user settings (section 10), so a key configured there would not be stripped.
- `--restricted` (pilot only) is described as ignoring user, project and local settings (`docs/agents/pilot.md:622-625`), and the subscription pilot works under it, so on the tested versions it does not break the login. The repo says nothing more about its effect on credentials.
- `--bare` is never used, so there is no evidence of its effect on login.
- `CLAUDE_CONFIG_DIR`: a throwaway config dir keeps the login only if `.credentials.json` is copied into it (`scripts/verify-mcp-closure.mjs:150-164`). That script was written against a file-based credential store; the fixtures come from Linux. Nothing covers macOS Keychain storage, or whether a moved config dir still finds a Keychain login.
- A desktop app launched from a menu does not inherit shell variables (`src/clipaths.ts:14-16` makes this point about the binary path). The repo does not discuss whether that affects login discovery.
- No login probe exists. The docs only state the prerequisite: "You need `claude` and `codex` installed and logged in" (`README.md:34`). A logged-out CLI shows up as a failed preflight probe or first turn, with whatever message the CLI prints.

**How subscription limits surface**
- As an error `result` envelope (`is_error: true` or a non-success `subtype`) whose text or stderr matches `/usage limit reached|rate.?limit|429|too many requests|quota exceeded|limit will reset/i`. The reset time is scraped from the first 10-digit unix epoch, else an ISO timestamp, in that text (`src/claude.ts:276-294`, `406-432`).
- "On a plan with overage disabled this is the wall a long unattended run hits - not a spend limit. It is recoverable by waiting" (`src/claude.ts:366-372`).
- The session survives a limit and is resumed after the wait (`src/claude.ts:388-394`). The wait is until reset plus one minute, or 15 minutes when no reset is given, capped by `budget.maxWaitMinutes` (`src/orchestrator.ts:5394-5474`).
- All turns on the machine share one subscription window, so a chat can push a run into a wait; this is "named rather than solved" (`docs/agents/pilot.md:230-237`). With several agents per room this contention will be the normal case.
- Pre-emptive braking exists only for Codex (`src/ratelimits.ts`). For Claude, the `rate_limit_event` utilisation figures are available in the stream but unused.

**Vendor terms**
- The repo says nothing. A grep of `README.md`, `AGENTS.md`, `docs/` and `src/` for terms of service, usage policy or plan names found no statement about whether driving a Pro or Max login headlessly from a third-party app is permitted. The only framing is "they use the subscriptions you already have" (`README.md:34`). This must be checked against Anthropic's current terms directly.

**Not covered by vibe-code**
- Detecting login state, plan tier or account identity before a turn.
- Confirming per turn that the subscription route was used (`apiKeySource` semantics on each route).
- macOS Keychain credential behaviour, including under `CLAUDE_CONFIG_DIR` and under a GUI-launched parent.
- Token refresh or expiry during long unattended use, and concurrent processes sharing one login.
- Settings-file or provider-variable routes to API billing, and subscription overage billing.
- The shape of `rate_limit_event` and of the error result when a limit is actually hit.
- Vendor terms.

## Reusable as-is in design

- Use `-p --output-format stream-json --verbose`, with the prompt on stdin and never as a positional argument; put variadic flags last.
- Mint the session UUID yourself with `--session-id`, then use `--resume <id>`. Once an id has been attempted it is spent, so persist "attempted" separately from "succeeded" and recover with `--resume`.
- Fork with `--resume <parent> --fork-session --session-id <child>`. The copy happens at session creation.
- Judge a turn by the `result` envelope (`is_error`, `subtype`), not the exit code.
- Context occupancy is the last assistant message's input plus cache-read plus cache-creation tokens, over `modelUsage[*].contextWindow`. Dedupe assistant events by `message.id`.
- `/compact` does nothing over `-p`; compaction means a handoff turn plus a new session.
- `--strict-mcp-config` plus `--mcp-config <0600 temp file>` isolates MCP. claude.ai connectors cannot be re-supplied that way.
- Plan mode injects its own plan-writing instructions; counter them with `--append-system-prompt`.
- Under `dontAsk`, tools not covered by `--allowedTools` are denied, not prompted. `--tools` is a closed allow-list.
- Strip `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN` from the child env for subscription use; the CLI prefers a key over the login when one is present.
- `total_cost_usd` is an API-equivalent work figure on a subscription, not a bill.
- `SessionStart` hooks fire under `-p` and on resume, and hook failures are silent. `--settings` `env` drops `PATH`.
- List models via the `initialize` control request, with no hardcoded list. Send `default` as "no `--model` flag". Effort values are `low|medium|high|xhigh|max` via `--effort`.
- A SIGKILLed or rate-limited session is resumable.
- Testing pattern: injectable exec, recorded per-version fixtures, and a `--help` flag check at startup.

## Still needs a spike

- A long-lived process with `--input-format stream-json`: multi-turn on one process, message framing, and lifecycle. vibe only sends one `initialize` request and closes stdin.
- Steering or injecting a message into a running turn, and the `interrupt_*` capabilities and `messaging_socket_path` that `init` advertises.
- Graceful interrupt versus SIGKILL, what the transcript holds after a mid-tool kill, and whether Bash, MCP and subagent child processes survive a killed parent (no process-group handling for agents).
- An interactive permission round trip (`--permission-prompt-tool`, or `can_use_tool` control requests). vibe has none.
- Attaching an app-hosted MCP server (stdio vs HTTP), MCP tool naming in `--allowedTools`, and MCP behaviour under `dontAsk` and `plan`.
- Subscription login on macOS: login-state detection, `init.apiKeySource` on each route, Keychain credentials with `CLAUDE_CONFIG_DIR` and a GUI-launched parent, token refresh, and several concurrent processes on one login.
- Other routes to API billing that the env strip does not close: settings-file keys or helpers, provider variables, and subscription overage.
- `rate_limit_event` as a structured source of utilisation and reset, including its shape when actually limited.
- Vendor terms for headless subscription use from a third-party app (not a code spike; check with Anthropic's terms).
- Whether `--resume` requires the same cwd, and session transcript listing or discovery.
- The CLI's own auto-compaction events in the stream, and how to detect or disable them.
- `--bare` and `--setting-sources`, and controlling `CLAUDE.md`, user hooks and plugins in headless mode. vibe's only lever is `--restricted` on the pilot, which should be verified against your installed CLI.
- Argv size limits for a large `--system-prompt` or `--json-schema`.
- The `init.model` versus answering-model mismatch seen in the fixture.
