# How vibe-code drives Codex: findings for the Agent Rooms spikes

> Source: [vibe-code](https://github.com/adam-hanna/vibe-code) (MIT, same owner), commit `1cf7236` (20 Nov 2026). Date of study: 3 Dec 2026. These findings are evidence to confirm in M0. They are not tested facts for this app.

**Headline:** vibe-code does not drive Codex turns through `codex app-server`. Every model turn is a one-shot `codex exec --json` child process, with the prompt on stdin. Its app-server client is real but uses only four methods (`initialize`, `initialized`, `account/rateLimits/read`, `model/list`) plus one notification (`account/rateLimits/updated`). It has no evidence for `thread/start`, `thread/resume`, `thread/list`, `turn/start`, `turn/steer`, `turn/interrupt`, `thread/compact/start` or approval requests.

All citation paths are relative to the vibe-code repo root. The clone is shallow (one commit), so every file's last-touched date reads 2026-11-20 and individual comments cannot be dated. The tested Codex version is `0.163.0`; most "measured" notes cite `0.157.1`.

Each section separates (1) what the code does, (2) what comments or docs say was learned the hard way, and (3) what is not done or has no evidence.

## 1. Process and protocol

**What the code does**

- **`codex exec` (all turns).** Four argv shapes in `src/codex.ts:748-796`:
  - New: `exec --json [-m <model>] -c model_reasoning_effort="<effort>" [-c mcp_servers.<name>.enabled=false ...] -s <sandbox> --skip-git-repo-check -C <cwd> [--output-schema <file>] -o <outFile> -`
  - Resume: `exec resume <threadId> --json [-m ...] -c model_reasoning_effort="..." [mcp args] --skip-git-repo-check [--output-schema <file>] -o <outFile> -` (no `-s`, no `-C`).
  - Fork: `exec fork <parentId> ...` with the same flags as resume.
  - Two-call fork fallback: bare `exec fork <parent> [--json]` with empty stdin to mint a thread, then `exec resume` on it (`src/codex.ts:716-746`).
- **Pilot chat variant** (`src/pilotcodex.ts:101-124`): `exec [resume <id>] --json [-m] [-c model_reasoning_effort=...] --skip-git-repo-check --ignore-user-config --disable <feature> (x14) -c web_search="disabled" -c model_instructions_file="<path>" <sandbox args> [-C cwd] -`.
- **Preflight probe**: `exec --json [-m] -c model_reasoning_effort=... [mcp args] -s <sandbox> --skip-git-repo-check -C <cwd> -` (`src/preflight.ts:388-406`, `src/adapters/codex-adapter.ts:79`).
- **Helpers**: `codex mcp list --json <-c overrides>` (`src/mcp.ts:265-267`), `codex exec fork --help` (`src/codex.ts:443`), `codex --version` (`src/cliversions.ts:63`).
- **`codex app-server`**: argv is just `['app-server']`, stdio pipes (`src/appserver.ts:391-398`).
- **`codex mcp-server`**: not used anywhere.

**exec JSONL events parsed** (`src/codex.ts:225-254`, `src/progress.ts:417-442`, `src/pilotcodex.ts:212-226`):

| Event | Use |
|---|---|
| `thread.started` `{thread_id}` | thread ID |
| `turn.started` | seen in fixtures, not acted on |
| `item.started` / `item.completed` `{item:{id,type,text}}` | progress; `agent_message` text is the reply |
| `turn.completed` `{usage:{input_tokens, cached_input_tokens, cache_write_input_tokens, output_tokens, reasoning_output_tokens}}` | token usage |
| `turn.failed` `{error:{message}}` | fails the turn |
| top-level `error` | recorded, not fatal |

- Known item types are `agent_message`, `reasoning`, `command_execution`, `web_search`, `file_change`, `mcp_tool_call`, `todo_list`, `error` (`src/progress.ts:345-351`).
- Text is read only at `item.completed`; there is no delta streaming on this route.
- Real recorded stream: `tests/fixtures/cli/codex-0.163.0/stdout.jsonl`.

**App-server framing and correlation** (`src/appserver.ts`):

- Newline-delimited JSON, with no `"jsonrpc":"2.0"` member (`:9-17`).
- A `LineDecoder` reassembles lines across chunks (`:27-38`).
- Requests are `{method, id, params?}` with an incrementing numeric id from 0 (`:184,198`), tracked in a pending map with a per-request timeout.
- Classification (`:57-85`): method without id is a notification; method with id is a server request and is dropped (returns `null`); numeric id plus `error:{code,message}` or `result` is a response.
- Handshake (`:170-173`): request `initialize` with `{clientInfo:{name:'vibe',title:'vibe',version:'1'}}`, then notification `{method:'initialized', params:{}}`.
- Timeouts: handshake 15s, request 10s (`src/ratelimits.ts:197-198`).

**Learned the hard way (quotes)**

- "app-server rejects every call with `-32600 Not initialized` unless `initialize` carried a `clientInfo` object, so this is not decoration." (`src/appserver.ts:127-130`)
- "`initialize`, then the `initialized` notification. Order is load-bearing." (`src/appserver.ts:169`)
- "app-server is experimental and anything it prints to stdout that is not a JSON-RPC message - a warning, a progress line - must be skipped" (`src/appserver.ts:52-55`)
- "A chunk boundary lands mid-message as soon as a payload exceeds the pipe buffer" (`src/appserver.ts:22-25`)
- A second request sent mid-handshake hit an uninitialised client, so all reads share one connect promise (`src/ratelimits.ts:231-237`).
- A dead child is invisible unless you watch close, hence `onClosed` (`src/appserver.ts:154-160`).
- A stub that never answered `initialize` hung the process until the pipes were destroyed on close (`src/appserver.ts:326-337`).
- On exec: "Only the verdict [`turn.failed`] fails the turn - treating every `error` as fatal would fail turns that completed." (`src/codex.ts:141-145`)
- Non-zero exit with valid output is accepted with a warning (`src/codex.ts:617-622`).
- "Codex reports environment failures with exit code 0" (`src/adapters/codex-adapter.ts:52-53, 90`).
- A `max_output_tokens` cut-off is detected by substring in the failure message (`src/codex.ts:870`).
- "Prompts go over stdin, never argv" (`AGENTS.md:492`); the trailing `-` is required on resume and fork (`src/codex.ts:673`).

**Not done:** no turn over app-server, no streamed deltas, no server-request handling.

## 2. Threads: start, resume, list

**What the code does**

- Start is implicit in `codex exec`. The ID comes from `thread.started.thread_id`, falling back to a stderr banner regex `/session id:\s*([0-9a-fA-F-]{36})/` (`src/codex.ts:131, 849-850`).
- Resume is `exec resume <id>`; fork is `exec fork <id>`.
- There is no thread listing. The only lookup is finding a rollout file by name suffix under `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-…-<threadId>.jsonl` (`src/pilotcodex.ts:190-209`).

**Learned the hard way**

- "`resume` accepts neither -C nor -s: it takes its working directory from the spawned process cwd, and its sandbox defaults to read-only. It does NOT inherit -m or the reasoning effort either, so both are re-sent every turn - omitting them silently drops back to the config.toml default model." (`src/codex.ts:655-660`); the same holds for `fork` (`src/codex.ts:669-673`).
- Thread IDs are provider-minted: "there is no client-chosen equivalent of Claude's `--session-id`" (`src/codex.ts:85-89`; `src/slots.ts:233-235`).
- "`codex exec fork <id>` copies the thread and runs the turn on the copy, so the parent stays resumable." (`src/codex.ts:85-86`)
- A bare `exec fork <parent>` with no prompt "copies the thread and runs no turn, so it reports no usage" (`src/codex.ts:680-682`).
- Fork flag support varies by version, so `exec fork --help` is probed; the direct form was pinned against `0.150.0-alpha.8` (`src/codex.ts:456-461`).
- "A resumed thread keeps writing to the file it was created in, so the search cannot stop at today." (`src/pilotcodex.ts:186-187`)
- A stale `-o` output file from a previous attempt was once read as the new turn's result, so it is renamed aside before each spawn (`src/codex.ts:642-653`).

**Not done:** `thread/start`, `thread/resume`, `thread/list`, `thread/read`.

## 3. Instructions

**What the code does**

- Run turns have no system-level channel. The person's standing instructions are prepended to the stdin prompt on every turn (`withStanding`, `src/prompts.ts:2414-2418`; used at `src/codex.ts:823`).
- The pilot replaces base instructions with `-c model_instructions_file="<tmpfile>"`, written per turn (`src/pilotcodex.ts:114-115, 243-245`).
- `AGENTS.md` is left to Codex's own loading; nothing here controls it.

**Learned the hard way**

- "`model_instructions_file` replaces Codex's base instructions… measured, the turn's input fell from ~12K tokens to ~7.6K with a short file. It is re-read on a resume" (`src/pilotcodex.ts:54-56`).
- "A file and not `-c developer_instructions="…"`, because… Windows caps a whole command line at 32,767 characters." (`src/pilotcodex.ts:57-59`)
- JSON string syntax is valid TOML for `-c` values (`src/pilotcodex.ts:112-113`).
- `-c shell_environment_policy.set.FOO=...` delivers variables but "silently ignores `PATH`"; PATH arrives by process inheritance (`src/adapters/codex-adapter.ts:43-47, 135-140`).

**Not done:** `developer_instructions` and app-server base/developer instruction params are untested.

## 4. MCP

**What the code does**

- vibe-code hosts no MCP server for Codex. It only restricts the user's existing servers.
- Before every Codex child it runs `codex mcp list --json` (with the same `-c` overrides, in the child's cwd) and adds `-c mcp_servers.<name>.enabled=false` for each server the role was not granted (`src/mcp.ts:305-359`; `src/codex.ts:692-695`).
- The listing is parsed as an array of `{name, enabled}`; non-bare-key names are refused.
- The pilot uses `--ignore-user-config` instead (`src/pilotcodex.ts:48-50`).
- The only server-definition shape in the repo is stdio in `config.toml`: `[mcp_servers.marker]` with `command`, `args`, `startup_timeout_sec` (`scripts/verify-mcp-closure.mjs:66-74`).

**Learned the hard way**

- "Measured on codex-cli 0.157.1 in a throwaway `CODEX_HOME`: `-c 'mcp_servers={}'` MERGES into the configured table - both test servers stayed enabled - while `-c mcp_servers.<name>.enabled=false` disables that one server." (`src/mcp.ts:29-32`)
- `codex mcp list` "lists user-level and trusted-project (`.codex/config.toml`) servers" (`src/mcp.ts:33-35`).
- "`--ignore-user-config` would be a true replace… it discards the person's whole Codex config"; "Auth still comes from `CODEX_HOME`" (`src/mcp.ts:37-41`; `src/pilotcodex.ts:48-50`).
- An app-server that only answers `initialize`, `account/rateLimits/read` and `model/list` did not launch a configured MCP server: "MCP servers belong to a thread… If a caller ever starts a thread here, that stops being true" (`src/appserver.ts:380-388`).

**Not done:** adding a server via `-c mcp_servers.<name>.command=...`, HTTP MCP, and per-thread MCP config over app-server.

## 5. Sandbox and approvals

**What the code does**

- Sandboxes: `read-only` (default for judging seats), `workspace-write` (writers), `danger-full-access` (allowed by config), passed as `-s` on new threads only (`src/types.ts:32`; `src/roles.ts:802-804`; `src/config.ts:99`).
- Pilot: `-c sandbox_mode="workspace-write"` plus `-c sandbox_workspace_write.writable_roots=[...]`, or `--dangerously-bypass-approvals-and-sandbox` for YOLO (`src/pilotcodex.ts:89-98`).
- No approval policy is ever set and there is no approval round trip. Server-initiated requests are discarded: "A method *with* an id is a server-initiated request. Nothing here answers one" (`src/appserver.ts:68-71`).

**Learned the hard way**

- "`codex exec` has no per-command allow-list - its approvals are off on that road - so outside YOLO every command may run *inside the sandbox*" (`src/pilotcodex.ts:39-43`).
- Two notes conflict on resume:
  - Settled rule: "`codex exec resume` takes no `-s` flag, so the sandbox silently reverts after the first turn" (`AGENTS.md:481-482`; `src/roles.ts:1162-1166`), so writers always get a fresh `exec`.
  - Newer measurement: on 0.157.1 "a resumed thread under this [`-c sandbox_mode`] override wrote inside the repository and was refused (`read-only file system`) writing to the home directory" (`src/pilotcodex.ts:35-37`). `docs/agents/pilot.md:587-592` calls this "new evidence against the settled" rule, "not been revisited for runs".
- A read-only sandbox failure on Windows looked like a PATH problem (`src/adapters/codex-adapter.ts:48-51`). This is Windows-only and less relevant to a macOS-first app.

**Not done:** approval request methods and response shapes are entirely uncovered.

## 6. Interrupt, cancel and steering

**What the code does**

- Cancel is `child.kill('SIGKILL')` on the exec process, rejecting with a `Cancelled` error (`src/proc.ts:411-436`). The latch then refuses new agent children (`src/cancel.ts:43-49`).
- The pilot uses an `AbortSignal` to the same kill (`src/pilotcodex.ts:253`).
- The fork-mint call is deliberately not interruptible: killing it "could leave a registered id with no conversation behind it" (`src/codex.ts:828-832`).
- The app-server child is killed on close (taskkill tree on Windows, `SIGKILL` elsewhere) (`src/appserver.ts:354-371`).

**Thread state afterwards:** not measured. The code only says a killed turn reports no usage ("Codex reports no usage until `turn.completed`", `src/progress.ts:941-944`). On non-rate-limit failures before any successful turn, the slot is discarded and a fresh thread started (`src/orchestrator.ts:5243-5249`). No note says whether a killed thread resumes cleanly.

**Not done:** `turn/interrupt`, `turn/steer`, any mid-turn input.

## 7. Model and effort

**What the code does**

- Model: `-m <name>`, omitted entirely when the value is `default` so Codex picks (`src/modelflag.ts:15-20`).
- Effort: `-c model_reasoning_effort="<effort>"` with values `low|medium|high|xhigh|max` passed through unmapped (`src/types.ts:6`; `src/mcp.ts:270-272`). Default is `xhigh` (`src/config.ts:97`).
- `model/list` is used over app-server (`src/models.ts:156-184`): params `{}` or `{cursor}`; result `{data:[{model|id, displayName, description, hidden, isDefault}], nextCursor}`; capped at 20 pages; `hidden:true` entries skipped; the `isDefault` entry is also offered as `default`.

**Learned the hard way**

- Hard-coded model lists aged badly, so there is "no fallback list in this file" (`src/models.ts:12-35`).
- "Neither is a promised interface, which is why both parsers fail closed" (`src/models.ts:30-32`).
- `model/list` works on the subscription without spending tokens (`src/models.ts:20-28`) and has no context-window field (`src/types.ts:98-99`).
- Model and effort must be re-sent on every resume (see section 2).

**Not done:** per-turn model or effort params over app-server; whether `max` is accepted by Codex is not evidenced (fixtures use `low`).

## 8. Context and compaction

**What the code does**

- Run turns record `turn.completed` usage only. `codex.contextWindow` is a manual setting, null by default (`src/config.ts:105-110`).
- The pilot reads Codex's own rollout file: the last line whose `payload.type === 'token_count'`, taking `payload.info.last_token_usage.input_tokens` and `payload.info.model_context_window` (`src/pilotcodex.ts:145-181`). It fails closed to null.
- There is no Codex compaction. The only mechanism is rotation: ask for a handoff summary and start a new thread (`docs/agents/pilot.md:493-496`; `src/context.ts:262-273`).

**Learned the hard way**

- "`cached_input_tokens` is a SUBSET of `input_tokens`, and `reasoning_output_tokens` a subset of `output_tokens`… Summing all four here would count the same prompt twice." (`src/codex.ts:174-181`)
- `turn.completed` usage is summed over every request in the turn: "40,078 input tokens against a last prompt of 14,280 - so it overstates occupancy" (`src/pilotcodex.ts:130-134`).
- "`ThreadTokenUsage.modelContextWindow` exists only on the `thread/tokenUsage/updated` push notification, delivered to a client the app-server is driving a thread for; no request or response returns it, `thread/read` carries no tokenUsage and `model/list` has no window field." (`src/types.ts:96-101`) This is a claim from reading the protocol; vibe-code never received that notification.

**Not done:** `thread/compact/start`, auto-compaction detection, any live use of `thread/tokenUsage/updated`.

## 9. Auth, environment and rate limits

**What the code does**

- **Binary discovery**: `VIBE_CODEX_BIN`, then settings, then PATH and fallbacks (`~/.local/bin/codex`, `/usr/local/bin/codex`) (`src/codex.ts:19-45`).
- **Version**: `codex --version` parsed by regex; it prints `codex-cli 0.163.0` (`src/cliversions.ts:60-68`; `src/config.ts:63-64`).
- **Login**: no explicit check. A not-logged-in state surfaces only as a failed turn or failed app-server call.
- **Env** (`src/auth.ts:54-128`): on the subscription route it deletes `CODEX_API_KEY` and `OPENAI_API_KEY` from the child env; on the API route it sets `CODEX_API_KEY`. `CODEX_HOME` is honoured, and `auth.json` lives there (`scripts/verify-mcp-closure.mjs:63-65`).
- **Rate limits** (`src/ratelimits.ts`):
  - Request `account/rateLimits/read` with no params; notification `account/rateLimits/updated` (`:205-206`).
  - Shape: `{rateLimits:{primary:{usedPercent, windowDurationMins, resetsAt}, secondary:{…}, rateLimitReachedType?, planType}}` (`:53-113`).
  - One connection per run, 60s cache, updated by pushes.
  - Policy: a reached limit means wait until reset; `usedPercent >= 95` means stop (`:137-167`).
  - Fallback is a text regex on failure output: `/usage limit reached|rate.?limit|429|too many requests|quota exceeded|limit will reset/i` (`src/claude.ts:406-407`; `src/pilotcodex.ts:271`).

**Learned the hard way**

- "both CLIs prefer a key to a login when one is set (measured… `codex exec` answers a bogus `CODEX_API_KEY` with a 401)" (`src/auth.ts:14-19`).
- `resetsAt` is unix seconds, with a guard for milliseconds (`src/ratelimits.ts:38-51`).
- `rateLimitReachedType` was absent on a healthy account, so absent means not reached (`src/ratelimits.ts:90-93`).
- A cached "reached" reading or one past its reset must never be reused (`src/ratelimits.ts:292-316`).
- "older Codex builds have no `app-server` subcommand at all", so a single failure disables the monitor (`src/ratelimits.ts:216-220`).
- "No output mode returns [cost], and no app-server endpoint returns money" (`AGENTS.md:472-473`).

**Not done:** account or login-status methods, login flow.

## 10. Version sensitivity

- Tested: `codex: '0.163.0'` (`src/config.ts:73-76`). Fixtures exist for 0.157.1 and 0.163.0. Fork was first pinned on `0.150.0-alpha.8`.
- Policy is "Tested, not a floor": a mismatch warns; a refusal happens only when `codex exec --help` or `codex exec resume --help` does not declare a flag a run passes (`src/cliversions.ts:20-32, 193-218`).
- An unknown item type warns once and never fails a turn (`src/progress.ts:327-345`).
- Observed drift: the default model changed under them (`gpt-5.6-luna` to `gpt-6-astra`, `src/config.ts:93-95`); the session banner moves between stdout and stderr by version (`src/codex.ts:729-731`); the cached-token count differs between the two fixtures.
- No renamed app-server methods are recorded.

## 11. Testing

- **Injected exec**: every adapter takes a `RunFn`, so tests fake the child with no spawn (`src/codex.ts:628-631`).
- **Recorded fixtures**: `scripts/record-cli-fixtures.mjs` runs one real turn per CLI bump and stores `stdout.jsonl`, `last-message.json` and `meta.json` (argv, version). `tests/cli-fixtures-contract.test.ts` replays them through the real parsers and fails if the tested version has no fixture.
- **App-server**: an in-memory fake transport for correlation, timeout and notification tests (`tests/appserver-client.test.ts`, `tests/ratelimits-monitor.test.ts`), plus a Node stub child for the real spawn path (`tests/appserver-spawn.test.ts`, `tests/helpers/stub-server.ts`).
- **Flag drift**: `tests/cli-flags-source.test.ts` checks flag literals in source against `CLI_FLAG_REQUIREMENTS`.
- **Manual real-CLI check**: `scripts/verify-mcp-closure.mjs` uses a throwaway `CODEX_HOME` with a copied `auth.json` and a marker MCP server that writes a file on launch.

## Subscription login

The owner's requirement is that agents run on the user's ChatGPT plan login, never on API keys. This is what vibe-code shows about that, and what it does not.

**How the two routes are distinguished**

- The route is one machine-wide setting per vendor, `auth.openai`: `"subscription"` (default) or `"api"` (`src/auth.ts:43-51`; `docs/configuration.md:32`). A committed project file that sets `auth` is refused, because "which account pays is a fact about one person" (`src/auth.ts:27-29, 84-91`).
- The route is enforced only through the child's environment. `agentEnv('codex')` builds the env for every Codex child: run turns, the fork mint, preflight probes, `codex mcp list`, the app-server and the pilot (`src/auth.ts:108-128`; `docs/agents/pilot.md:409-412`).
- vibe-code never reads, writes or inspects Codex's own credentials. "Subscription" means "the CLI's own login" as left by the user's earlier `codex login` (`src/auth.ts:14`; `README.md:34`; `docs/getting-started.md:7`).

**Env vars stripped and set, and why**

- Subscription route: `CODEX_API_KEY` and `OPENAI_API_KEY` are deleted from the child's env; nothing else changes (`src/auth.ts:54-57, 116-117`; asserted in `tests/auth.test.ts:49-60`).
- API route: both are deleted, then `CODEX_API_KEY` alone is set, from the app's keychain-held key, else from the parent's `CODEX_API_KEY` or `OPENAI_API_KEY` (`src/auth.ts:112-126`). With no key anywhere the spawn is refused "because the alternative is a child that quietly falls back to the login" (`src/auth.ts:23-25`).
- Why strip: "both CLIs prefer a key to a login when one is set (measured: … `codex exec` answers a bogus `CODEX_API_KEY` with a 401) - so a key lying in somebody's shell would otherwise bill them under a setting that says nothing is billed." (`src/auth.ts:14-19`)
- Caveat on the evidence: the measurement names `CODEX_API_KEY` on `codex exec`. `OPENAI_API_KEY` is stripped as "OpenAI's usual name for it" (`src/auth.ts:112`), but the repo records no measurement that Codex reads it, and none for app-server.
- Keys are also redacted from all child output, because "a vendor's 401 quotes the key it was sent" (`src/auth.ts:38-40`; `src/heldkeys.ts:11, 50`).

**Evidence of which route a turn actually used**

- None is collected per turn. The exec JSONL stream carries no auth or account field that the code reads (`src/codex.ts:225-254`), and the code calls no account or auth-status method.
- The only account-level signal is `planType` in the `account/rateLimits/read` result. It is stored and printed (`codex rate limit (plus): …`) but never used to verify the route (`src/ratelimits.ts:101, 122-126`; `src/types.ts:142`). The test stub uses `planType: 'plus'` (`tests/helpers/stub-server.ts:44-52`). What `planType` reads under an API key is not recorded.
- `src/types.ts:362-367` mentions that app-server also "exposes `account/usage/read`" (daily account-wide token buckets) and a `credits.balance` that "does not move when subscription-metered work is done". These are described, not called anywhere in the code.

**Things that could silently switch billing or break the login**

- A key in the inherited environment is the one silent switch the repo found, and stripping it is the whole defence (above).
- `CODEX_HOME` decides where the login is read from. `auth.json` lives there; the verification script builds a throwaway `CODEX_HOME` by copying `auth.json` (mode 0600) and real turns then run on it (`scripts/verify-mcp-closure.mjs:15-17, 62-79`). So a relocated or empty `CODEX_HOME` has no login unless `auth.json` is copied in. vibe-code itself never sets `CODEX_HOME` for product children; it only inherits it.
- `--ignore-user-config` does not break the login: "Auth still comes from `CODEX_HOME`, which is the subscription." (`src/pilotcodex.ts:48-50`). The pilot runs this way on the subscription.
- `-c` overrides used by vibe-code (`model_reasoning_effort`, `mcp_servers.*.enabled`, `sandbox_mode`, `model_instructions_file`, `web_search`) are not noted to affect auth. The repo deliberately avoids `--ignore-user-config` on runs because it would discard "model providers, profiles" (`src/mcp.ts:37-41`); a user `config.toml` that names another model provider is therefore inherited as-is on runs, and the repo does not examine what that does to billing.
- All work is headless (stdin prompt, no TTY) and runs on an existing login. The repo never performs a login headlessly and says nothing about token refresh or expiry during long runs.

**How subscription rate limits surface**

- Proactively, over app-server: `account/rateLimits/read` and pushed `account/rateLimits/updated`, as percent-of-window with `primary` and `secondary` windows, `resetsAt`, optional `rateLimitReachedType`, and `planType` (`src/ratelimits.ts:53-113, 205-206`). "on a subscription the window, not cost, is what ends a long unattended run" (`src/orchestrator.ts:6083-6086`).
- Reactively, on exec: a failed turn whose `turn.failed` message or stderr matches `/usage limit reached|rate.?limit|429|too many requests|quota exceeded|limit will reset/i` is treated as a rate limit and waited out (`src/claude.ts:406-417`; `src/pilotcodex.ts:270-272`).
- The reading is optional by design: "the account may not be logged in", and any failure disables the monitor for the run (`src/ratelimits.ts:216-220`). A test models a not-logged-in server as error `-32000 'not logged in'`; that is a stub, not a recorded real response (`tests/ratelimits-monitor.test.ts:240-247`).

**Do `codex exec` and `codex app-server` both work on the subscription login?**

- `codex exec`: yes, by every piece of evidence. It is the default route for all turns, the docs state it ("they use the subscriptions you already have", `README.md:34`), and the recorded fixtures were made on it ("It spends a few thousand tokens on each subscription", `scripts/record-cli-fixtures.mjs:15-16`).
- `codex app-server`: yes, for the three calls vibe-code makes. It is spawned with the same `agentEnv('codex')` ("The same account the turns it watches are billed to", `src/appserver.ts:393-394`), and `model/list` is described as answering "on the subscription and without spending a token" (`src/models.ts:20-28`). Under a `CODEX_HOME` holding only a copied `auth.json`, it "answered `initialize`, `account/rateLimits/read` and `model/list`" on 0.157.1 (`src/appserver.ts:382-386`).
- Not shown: any model turn over app-server on the subscription. vibe-code never starts a thread there.

**Vendor terms**

- The repo says nothing about OpenAI's terms for headless or automated use of a ChatGPT-plan login. A search of the README, `AGENTS.md`, `docs/` and the auth and pilot sources for terms, policy or permission language found none. The project simply treats it as the default.

**Not covered by vibe-code**

- Verifying, per turn or per session, that the subscription (not a key) was used.
- Any app-server account or login method (login start, login status, logout), and the shape of `account/usage/read`.
- What `planType` or the rate-limit payload looks like on an API key.
- Whether `OPENAI_API_KEY` alone switches Codex to API billing; whether app-server honours the same variables as exec.
- The contents or format of `auth.json`, token refresh, and behaviour when the login expires mid-run.
- Whether `auth.json` can be shared safely by several concurrent Codex processes (vibe-code runs several exec children at once on one `CODEX_HOME`, but records no observation about it).
- Vendor terms.

## Reusable as-is in design

- App-server framing: NDJSON, no `jsonrpc` member, numeric ids, tolerate non-JSON stdout lines, reassemble lines across chunks.
- Handshake: `initialize` with `clientInfo{name,title,version}` (mandatory, else `-32600 Not initialized`), then the `initialized` notification, in that order; serialise concurrent callers behind one handshake.
- `model/list` shape and pagination; no hard-coded model list; `default` means send no model.
- `account/rateLimits/read` and `account/rateLimits/updated` shape, `resetsAt` in seconds, absent `rateLimitReachedType` means not reached.
- Token arithmetic: cached is a subset of input, reasoning a subset of output; turn usage is a per-turn sum, not occupancy.
- Rollout file location and its `token_count` event (unpromised format; fail closed).
- Strip `CODEX_API_KEY` and `OPENAI_API_KEY` from every Codex child for subscription use; `CODEX_HOME` relocates config and auth, and `auth.json` there is the login.
- `--ignore-user-config` keeps the subscription login while dropping `config.toml`.
- `-c` overrides: values are TOML, JSON strings work; `mcp_servers={}` merges, `mcp_servers.<name>.enabled=false` disables; `model_instructions_file` replaces base instructions and is re-read on resume; `model_reasoning_effort`, `sandbox_mode`, `sandbox_workspace_write.writable_roots`, `web_search`.
- The `codex exec` route as a proven fallback: argv shapes, the resume/fork inheritance rules, event names, and "only `turn.failed` is fatal".
- Test technique: fake transport, stub child, recorded fixtures per version, help-text flag check instead of version floors.
- Lifecycle hygiene: watch child close, kill and destroy pipes on close, separate handshake and request timeouts.

## Still needs a spike

- Everything about turns over app-server: `thread/start`, `thread/resume`, `thread/list`, `turn/start` params, the streamed notification names for text deltas, tool calls, completion and errors.
- `turn/interrupt` and `turn/steer`, and thread state after an interrupt or a killed process.
- Approval requests from server to client: method names, params, response shape, and how approval policy is set per thread.
- Attaching our own MCP server to a thread (stdio or HTTP, via `-c` on app-server spawn or per-thread config); vibe-code only ever disables servers.
- `thread/compact/start` and auto-compaction signals; whether `thread/tokenUsage/updated` really carries `modelContextWindow`.
- Instructions over app-server (base or developer instructions per thread) and how `AGENTS.md` interacts.
- Per-thread cwd, model, effort and sandbox over app-server, and whether they persist across `thread/resume` (they do not on `exec resume`).
- The sandbox-on-resume contradiction in section 5, re-measured on the current version.
- Subscription login: a positive check that a session is on the ChatGPT plan (account or auth-status method, or `planType`), detection of a missing or expired login, model turns over app-server on the subscription, and the vendor's terms for headless use.
- Multiple concurrent threads on one app-server process, and whether MCP servers start once a thread exists.
- Whether any of the 0.157.1 measurements still hold on 0.163.0 or later.
