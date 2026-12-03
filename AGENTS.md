# Agent Rooms

Instructions for coding agents (Claude Code, Codex, and others) working in this repo.
`CLAUDE.md` is a symlink to this file. Edit `AGENTS.md` only.

## What this is

A desktop app where one person creates chat rooms, puts several AI coding agents in each, and lets them hand work to one another. The app starts and drives every agent itself through the vendor CLIs' headless protocols. "Agent Rooms" is a placeholder name.

The spec is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. It is the source of truth. Read the relevant section before designing or building anything, and cite section numbers (for example "PRD 7.2") in commits and PR descriptions when a change implements one.

## Current state

No application code exists yet. Work starts at milestone M0 (PRD 13). When the scaffold lands, add the build, test, lint and run commands to this file.

The M0 spike code is in `spikes/`. It is throwaway and is not the application. `spikes/README.md` gives its build and test commands (`cargo build` and `cargo test` in `spikes/`). The spikes record their results in `docs/drivers.md`.

## Stack

The providers are Claude Code and Codex only. Gemini CLI and the generic ACP driver are deferred (PRD 5, "Deferred: Gemini CLI and ACP"). Do not build or test them.

Tauri 2, Rust core on tokio, SQLite via `sqlx` (WAL mode), `axum`, `rmcp` for the MCP server, React and TypeScript frontend. Verify current crate versions before pinning.

macOS is the first release target. Linux must build but is not a release target. Windows, native and WSL, is deferred until after v1 (PRD 5, "Deferred: Windows and WSL"). v1 uses only the `native` launch environment. Do not write platform-specific code where a portable option exists, so that Linux and a later Windows port stay possible. Where paths, signals or process handling must be platform-specific, keep that code in one place.

Planned layout (PRD 5):

```
src-tauri/src/
  hub/          rooms, routing, guardrails
  supervisor/   member actor, state machine, turn queue
  drivers/      mod.rs (trait), claude.rs, codex.rs, external.rs
  bus_mcp/      MCP server and tool handlers
  store/        migrations, queries
  worktree.rs
  commands.rs   Tauri commands
  events.rs     Tauri event payloads
src/            React UI
```

## Vocabulary

Use the terms from PRD 3 with exactly their meanings, in code and in prose: room, member, agent, moderator, supervisor, hub, driver, session, turn, delivery, bus tools, protocol card, external member.

The two that get confused: the **moderator** is an LLM agent the user configures. The **supervisor** is Rust code in the app and is not an LLM.

## Rules the code must keep

- A message is committed to SQLite before any delivery for it is attempted.
- All hub mutations go through one channel to one task. No other code writes messages, deliveries or routing rows.
- The supervisor is the only code that calls a driver. A member runs one turn at a time.
- Provider names stay out of `hub/` and `supervisor/`. Anything provider-specific belongs in `drivers/` or `providers.json`. Model names never go in Rust source.
- `from` on a message is always derived from the member token. No tool accepts a sender name.
- The UI holds no source of truth. It renders state from the core and sends user actions.
- On startup, every delivery left `in_turn` is reset to `pending`.
- Child processes die with the core, also when the core crashes. The macOS mechanism is a *verify* for M0 (PRD 5, "Process cleanup").
- The app stores no credentials and does not log the environment it passes to child processes. Message bodies and tool inputs are logged only at debug level.
- Agents run on the user's subscription login. The app never requires an API key. The core removes API-key environment variables from agent processes by default. An API key is the fallback only when a provider has no subscription login. A missing key is an error only when there is also no login. A login that the user must renew is a separate state with its own message (PRD 5, "Agent process environment", (e)).
- Never launch Claude with `--bare` (PRD 6.2).
- The preset "Full auto" runs an agent with the safety checks of its CLI off. It must be available for each agent, and the UI must show it (PRD 6.4).
- Database changes are migrations from day one. Do not edit a migration that has been committed.

## Process

- Build milestones in order. Do not start one until the previous one meets its "done when" test (PRD 13).
- M0 spikes are throwaway. Their job is to replace every *verify* in PRD 5 and 6.2 with a tested answer.
- When a vendor protocol differs from PRD 6.2, follow the vendor's current documentation and record the difference in `docs/drivers.md`. Vendor protocols change often, so check the docs instead of relying on memory.
- Stop and ask the owner before building on any of the open questions in PRD 2 (vendor terms, default permission preset, external members in v1, product name).
- `docs/reference/vibe-code/` holds lessons from the owner's earlier app. Read it before you work on a driver, on process handling or on the Tauri shell. It is evidence, not a spec.
- If the PRD is wrong or incomplete, say so and propose the change. Do not silently diverge from it.

## Tests

- Hub and supervisor tests use a scripted `FakeDriver`. No unit test may need a real CLI.
- Every routing rule in PRD 7.2 and every guardrail in PRD 7.5 has a unit test.
- A property test covers interleaved sends, turn completions and simulated crashes: `seq` has no gaps, and every delivery ends `done` or `failed`.
- Tests against real CLIs run only when `AGENTROOMS_LIVE_TESTS=1`.

## Writing style

Write prose in ASD-STE100 Simplified Technical English. This applies to documentation, code comments, commit messages, PR descriptions and messages to the owner. Strict compliance is not required. Aim for about 80%:

- Use short sentences. One instruction or one idea per sentence.
- Use the active voice and the simple present tense where possible.
- Use one word for one meaning, and use the same word each time. The terms in "Vocabulary" above are the approved technical names.
- Prefer simple, common words. Do not use idioms or slang.
- Write instructions as commands ("Run the tests", not "The tests should be run").

Clarity and accuracy come first. Break an STE rule when the rule makes the text less clear.

## Git and worktrees

- `main` is the release branch. `develop` is the integration branch.
- Do all work in a git worktree in `.worktrees/`, on its own branch. Never work in the root project directory. Never commit directly to `develop` or `main`.
- Create the worktree from `develop`: `git worktree add .worktrees/<name> -b <branch> develop`. Then make every edit and run every command inside that worktree.
- `.worktrees/` is ignored by git. Do not commit anything from the root that points into it.
- Commit or push only when asked.
- A PR that completes an issue says `Closes #N` in its description. Repeat the keyword before every issue number (`Closes #1, closes #2`). GitHub closes only the first issue otherwise.
