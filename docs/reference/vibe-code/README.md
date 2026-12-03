# vibe-code reference

Lessons from the owner's earlier app, [vibe-code](https://github.com/adam-hanna/vibe-code) (MIT, same owner). The study used commit `1cf7236` (20 Nov 2026) and was done on 3 Dec 2026. Nothing in vibe-code was built or run.

These files are evidence. They are not a spec, and they are not tested facts for this app. Some measurements are from older CLI versions. Confirm each one in M0 before you rely on it.

| File | Subject |
| --- | --- |
| [claude-code.md](claude-code.md) | How vibe-code drives Claude Code |
| [codex.md](codex.md) | How vibe-code drives Codex |
| [app.md](app.md) | Everything else: processes, shell environment, persistence, worktrees, frontend, Tauri, build, tests |

## What vibe-code is

vibe-code is a Rust, Tauri and TypeScript desktop app that drives Claude Code and Codex. It runs on the user's subscription login by default.

It differs from this app in these ways:

- **One process per turn.** Each turn is a new child process: `claude -p --resume <id>` or `codex exec resume <id>`. The prompt goes on stdin. A cancel is a SIGKILL. vibe-code never holds a long-lived session, never steers a running turn, and has no permission round trip.
- **Node core.** A Node host spawns the CLIs. Rust only relays. This app has a Rust core and no Node layer.
- **JSON files, no database.** This app uses SQLite.
- **No MCP server.** vibe-code hosts none. It only limits which of the user's MCP servers a child can reach.
- **No Gemini.** Nothing in these files covers Gemini CLI or ACP.

## Findings that are safe to rely on

These are measured in vibe-code or pinned by its tests. Confirm them on the current CLI versions, but design with them.

- Claude: put the prompt on stdin, never in argv. Put variadic flags last.
- Claude: the caller mints the session UUID with `--session-id`. An ID is spent on the first attempt. Recover with `--resume`.
- Claude: judge a turn by the `result` envelope, not by the exit code.
- Claude: context occupancy is the usage of the last assistant message. The `result` totals sum every request in the turn.
- Claude and Codex: a key in the environment wins over the login. Remove the key variables from each child.
- Claude: `total_cost_usd` is not a bill on a subscription. Do not show it as money.
- Codex: `codex exec resume` does not inherit model, effort, working directory or sandbox.
- Codex app-server: newline-delimited JSON, no `jsonrpc` member, and `initialize` must carry `clientInfo`.
- Codex: `model/list` and `account/rateLimits/read` answer on the subscription login.
- A GUI app does not have the user's shell environment. Read it from a login shell (`shellenv.rs`).
- Tests: injectable exec, recorded CLI output per version, and a `--help` flag check at startup.

## Findings that conflict with the PRD

- **Compact (PRD 6.2).** vibe-code recorded that `/compact` piped to `claude -p` is an ordinary user message and does nothing. The PRD sends `/compact` as a user message.
- **Context usage (PRD 6.2).** The PRD reads usage fields in result events. vibe-code found that those totals overstate occupancy by a large factor.
- **Session ID (PRD 6.2).** The PRD reads the Claude session ID from the init event. vibe-code mints it and passes `--session-id`.
- **Bus tools (PRD 6.2).** Resolved. The PRD now follows vibe-code: `--strict-mcp-config`, and the config in a file with mode 0600, because argv is readable by other processes and the bus URL holds the member token.
- **Live `/model` and `/effort` (PRD 6.2).** If `/compact` does nothing as a user message, these slash commands are also in doubt. vibe-code has no direct evidence.
- **Effort levels (PRD 6.3).** vibe-code passes `low`, `medium`, `high`, `xhigh` and `max` to both CLIs. The PRD has four levels.
- **Codex sandbox on resume.** vibe-code holds two notes that conflict. See codex.md section 5.

The PRD marks the first item *verify*. The others are open and are listed for the owner.

## Gaps that vibe-code exposes

- No check of which route a turn used. vibe-code removes the key variables and trusts the result.
- No login check. A CLI that is not logged in shows only as a failed first turn.
- No macOS evidence for credentials. The recorded output is from Linux, where the login is a file.
- No orphan control on macOS. An app crash leaves `claude` and `codex` alive.
- Agent kills are one SIGKILL to one process ID. Nothing shows whether the tool processes of an agent die with it.
- Routes to API billing that the strip does not close: keys or helpers in the CLI's settings files, provider variables, subscription overage.
- All agents on one machine share one subscription window.
- Vendor terms for headless subscription use are not addressed.

## What still needs a spike

- A long-lived Claude process with `--input-format stream-json`: several turns, steering, interrupt.
- All turns over Codex app-server: `thread/start`, `thread/resume`, `turn/start`, `turn/steer`, `turn/interrupt`, `thread/compact/start`.
- A permission round trip for each CLI.
- An MCP server hosted by the app, attached to each CLI.
- A positive route check per provider, and login detection.
- The macOS Keychain question for an app started from Finder.
- Process cleanup on macOS.
- Whether `thread/resume` inherits model, effort, working directory and sandbox.
- All of Gemini CLI and ACP.
- Whether the older measurements are still true on the current CLI versions.

Each report ends with its full list.

## vibe-code files worth porting

Paths are relative to the vibe-code repo root. See "Carry over directly" in [app.md](app.md).

- `app/src-tauri/src/shellenv.rs`: the login-shell probe and its tests.
- `app/src-tauri/src/applog.rs`: the append-only log, flushed per line.
- `app/src-tauri/capabilities/default.json` and the CSP in `tauri.conf.json`: no shell or file-system permission for the window.
- `app/src-tauri/src/lib.rs`: window lifecycle. Single instance first, hide on close, tray Quit with confirmation.
- `app/src-tauri/src/host.rs`: supervision patterns for child processes.
- `src/verify.ts:502-625`: the process-group kill. `src/commands.ts:149-180`: the identity check by process ID and start time.
- `src/proc.ts:48-117` and `src/clipaths.ts`: the CLI discovery order.
- `src/worktree.ts` and `docs/agents/run-worktrees.md`: worktree creation and its checks.
- `app/src/design/Markdown.tsx`, `tokens.css`, `theme.css` and `app/scripts/contrast.mjs`.
- `app/src/cockpit/model.ts`: a pure reducer over typed events.
- `Entitlements.plist` and the release check that starts the real bundle.
- `scripts/test.mjs`, `tests/cli-fixtures-contract.test.ts` and `scripts/record-cli-fixtures.mjs`: the test sandbox and the recorded-output tests.
- The `docs/agents/` layout, `REVIEW.md`, and the `Closes` rules in `AGENTS.md`.
