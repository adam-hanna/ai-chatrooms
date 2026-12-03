# AI Chatrooms

Instructions for coding agents (Claude Code, Codex, and others) working in this repo.
`CLAUDE.md` is a symlink to this file. Edit `AGENTS.md` only.

## What this is

A desktop app where one person creates chat rooms, puts several AI coding agents in each, and lets them hand work to one another. The app starts and drives every agent itself through the vendor CLIs' headless protocols. The product name is AI Chatrooms. New code and configuration use the identifier `aichatrooms`, for example `AICHATROOMS_LIVE_TESTS`, `.aichatrooms/` and `aichatrooms bus-proxy`. The file name of the PRD and the code in `spikes/` keep the old name.

The spec is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. It is the source of truth. Read the relevant section before designing or building anything, and cite section numbers (for example "PRD 7.2") in commits and PR descriptions when a change implements one.

## Current state

The application scaffold exists (issue #49). It has no product behaviour yet:

- `src-tauri/` is the Rust core: a Tauri 2 app with its logic in the library crate `ai_chatrooms`. `main.rs` only calls `ai_chatrooms::run`. The modules follow the layout below. `hub/`, `supervisor/`, `drivers/`, `bus_mcp/` and `worktree.rs` are empty and say what goes in them.
- `store/` opens SQLite in WAL mode in the app data directory and runs the migrations in `src-tauri/migrations/` at start. The first migration creates only `app_meta`. The PRD 10 schema comes in later migrations.
- `state.rs` starts the core in a background task. Commands wait for it with `CoreState::ready`.
- One command (`app_info`) and one event (`core://ready`) show the pattern. The UI listens first, then calls the command, because an event sent before the UI listens is lost.
- `src/` is the React UI. `src/core/` has the typed wrappers for commands and events. The UI calls the core only through them.
- `src/bindings/` holds TypeScript types that `ts-rs` generates from the Rust types. Do not edit them. A Rust test fails when they are not up to date.

Milestone M0 (PRD 13) is complete. The PRD holds the results of each spike. Milestone M1 is next.

The engineering design for M1 is `docs/design.md`. It fixes the module map, the shared types, the driver trait, the store API, the actor layout and the UI boundary. Read it before you write M1 code. Its code blocks are the contract between the M1 issues: change a contract only together with that document, in the same PR. Each M1 issue lists the files that it owns. Do not edit a file that your issue does not own.

The M0 spike code is in `spikes/`. It is throwaway and is not the application. `spikes/README.md` gives its build and test commands (`cargo build` and `cargo test` in `spikes/`). The spikes record their results in `docs/drivers.md`. Read "Summary for the drivers" in that file before you write driver code.

The driver process model is decided (PRD 2, D11): one long-lived `codex app-server` process, and one long-lived `claude` process for each agent, with no Node sidecar.

## Commands

You need Node 24, pnpm 12 (the version is in `packageManager` in `package.json`), Rust 1.100.1 with `rustfmt` and `clippy`, and the Tauri prerequisites for your OS. On Linux, CI installs the system packages in `.github/workflows/ci.yml`. The Tauri CLI is a dev dependency. Run it with `pnpm tauri`, not as a global tool.

Run every command from the repository root. Pass `--manifest-path` to cargo instead of a change of directory.

| Task | Command |
| --- | --- |
| Install | `pnpm install` |
| Run the app (dev) | `pnpm tauri dev` |
| Build the app bundle (macOS) | `pnpm tauri build --debug --bundles app` |
| Build the frontend | `pnpm build` (type check, then `vite build`) |
| Type check | `pnpm typecheck` |
| Lint and format check (Biome) | `pnpm lint` |
| Format (Biome, writes files) | `pnpm format` |
| Frontend tests (Vitest) | `pnpm test` |
| Rust format check | `cargo fmt --manifest-path src-tauri/Cargo.toml --check` |
| Rust format | `cargo fmt --manifest-path src-tauri/Cargo.toml` |
| Rust lint | `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` |
| Rust tests | `cargo test --manifest-path src-tauri/Cargo.toml` |
| Write the TypeScript bindings again | `UPDATE_BINDINGS=1 cargo test --manifest-path src-tauri/Cargo.toml bindings` |
| Spike tests | `cargo test --manifest-path spikes/Cargo.toml` |

Before you push, run the type check, the lint, both test suites, the Rust format check and the Rust lint. CI (`.github/workflows/ci.yml`) runs the same commands on macOS and Linux for each PR and each push to `develop`. CI does not run the spike tests: some of them test the host and fail on the CI runners.

The log filter is `RUST_LOG`, for example `RUST_LOG=ai_chatrooms=debug pnpm tauri dev`. The default is `info`.

Rules for core code:

- Do not use `unwrap`, `expect` or `panic!` outside tests. Clippy denies them. Return `ai_chatrooms::Error`. A Tauri command returns `CommandError`.
- Do not use the `sqlx::query!` macros. They need a database at build time. Use `sqlx::query` and `sqlx::query_as`.
- To add a Tauri command, follow the steps at the top of `src-tauri/src/commands.rs`. The capability in `src-tauri/capabilities/main.json` grants each command by name. Grant only what the UI uses.
- To add a migration, add a new file `src-tauri/migrations/<NNNN>_<name>.sql` with the next number.
- The product name is in one place: `productName` in `src-tauri/tauri.conf.json`. The window title and the UI read it from there.

## Stack

The providers are Claude Code and Codex only. Gemini CLI and the generic ACP driver are deferred (PRD 5, "Deferred: Gemini CLI and ACP"). External members are deferred until after v1 (PRD 6.5). Do not build or test them.

Tauri 2, Rust core on tokio, SQLite via `sqlx` (WAL mode), `axum`, `rmcp` for the MCP server, React and TypeScript frontend. Verify current crate versions before pinning.

macOS is the first release target. Linux must build but is not a release target. Windows, native and WSL, is deferred until after v1 (PRD 5, "Deferred: Windows and WSL"). v1 uses only the `native` launch environment. Do not write platform-specific code where a portable option exists, so that Linux and a later Windows port stay possible. Where paths, signals or process handling must be platform-specific, keep that code in one place.

Planned layout (PRD 5):

```
src-tauri/src/
  hub/          rooms, routing, guardrails
  supervisor/   member actor, state machine, turn queue
  drivers/      mod.rs (trait), fake.rs, claude/, codex/
  bus_mcp/      MCP server and tool handlers
  store/        migrations, queries
  model/        shared types
  cli_env/      login-shell probe, CLI discovery, provider status
  process/      start and stop of child processes, watchdog, startup sweep
  worktree.rs
  commands.rs   Tauri commands
  events.rs     Tauri event payloads
  state.rs      startup, recovery, shutdown
src/            React UI
```

## Vocabulary

Use the terms from PRD 3 with exactly their meanings, in code and in prose: room, member, agent, moderator, supervisor, hub, driver, session, turn, delivery, bus tools, protocol card, external member.

The two that get confused: the **moderator** is an LLM agent the user configures. The **supervisor** is Rust code in the app and is not an LLM.

## Rules the code must keep

- A message is committed to SQLite before any delivery for it is attempted.
- All hub mutations go through one channel to one task. No other code writes messages, deliveries or routing rows.
- The supervisor is the only code that calls a driver. A member runs one turn at a time. The supervisor enforces this itself: neither CLI refuses a second turn (PRD 7.4).
- Provider names stay out of `hub/` and `supervisor/`. Anything provider-specific belongs in `drivers/` or `providers.json`. Model names never go in Rust source.
- `from` on a message is always derived from the member token. No tool accepts a sender name.
- The UI holds no source of truth. It renders state from the core and sends user actions.
- On startup, every delivery left `in_turn` is reset to `pending`.
- Child processes die with the core, also when the core crashes. Each child process starts and stops through `process/`. A kill of a process group is not sufficient: use the stop procedure, the watchdog and the startup sweep of PRD 5, "Process cleanup". Platform-specific process code and `unsafe` stay in `process/platform.rs`.
- The app stores no credentials and does not log the environment it passes to child processes. Message bodies and tool inputs are logged only at debug level.
- Agents run on the user's subscription login. The app never requires an API key. The core removes API-key environment variables from agent processes by default. An API key is the fallback only when a provider has no subscription login. A missing key is an error only when there is also no login. A login that the user must renew is a separate state with its own message (PRD 5, "Agent process environment", (e)).
- Never launch Claude with `--bare` (PRD 6.2).
- An agent reaches the bus MCP server and no other MCP server, on each preset. Claude Code: `--strict-mcp-config` on each start. Codex: disable each configured server by name and set `features.apps: false`, then check that only the bus started (PRD 12).
- A driver sends the full launch settings on each start and each resume: MCP configuration, bus tool allowance, protocol card, permission preset, model and effort. The session of a CLI does not store them (PRD 6.2).
- The bus URL holds the member token. It never goes in the arguments of a process or in a log (PRD 9, PRD 12).
- A driver never logs the CLI outputs in the "Never log" list of `docs/drivers.md` above debug level, and never posts the compaction summary of a CLI to a room (PRD 12).
- A driver judges a Claude turn by `terminal_reason`, then `is_error`, then `subtype`. It never uses the exit code alone (PRD 6.1).
- A stop of a turn also cancels each steered message that has not started (PRD 6.1).
- The app keeps each "Always allow" rule itself. The app never writes to the settings files of the user or of a CLI (PRD 4, F6, PRD 12).
- Never start a member in the plan mode of Claude Code. Plan mode refuses the bus tools (PRD 6.2).
- The default permission preset for a new agent is "Edit in worktree". The user can change the default in the settings (PRD 6.4, PRD 11.8). Interim rule for M1 only: M1 has no approvals tray, so each agent runs on Full auto and the UI shows the warning badge (PRD 13, M1).
- The preset "Full auto" runs an agent with the safety checks of its CLI off. It must be available for each agent, and the UI must show it (PRD 6.4).
- Database changes are migrations from day one. Do not edit a migration that has been committed.

## Process

- Build milestones in order. Do not start one until the previous one meets its "done when" test (PRD 13).
- M0 spikes are throwaway. Their job is to replace every *verify* in PRD 5 and 6.2 with a tested answer.
- Where `docs/drivers.md` says "not tested", write a live test before you depend on the behaviour.
- When a vendor protocol differs from PRD 6.2, follow the vendor's current documentation and record the difference in `docs/drivers.md`. Vendor protocols change often, so check the docs instead of relying on memory.
- Stop and ask the owner before building on an open question in PRD 2. No question is open on 2026-12-03. A PRD rule with the mark "(proposed)" is a recommendation: build it as written, and tell the owner before you change it.
- `docs/reference/vibe-code/` holds lessons from the owner's earlier app. Read it before you work on a driver, on process handling or on the Tauri shell. It is evidence, not a spec.
- If the PRD is wrong or incomplete, say so and propose the change. Do not silently diverge from it.

## Tests

- Hub and supervisor tests use a scripted `FakeDriver`. No unit test may need a real CLI.
- Every routing rule in PRD 7.2 and every guardrail in PRD 7.5 has a unit test.
- A property test covers interleaved sends, turn completions and simulated crashes: `seq` has no gaps, and every delivery ends `done` or `failed`.
- Tests against real CLIs run only when `AICHATROOMS_LIVE_TESTS=1`.
- Driver parser tests replay recorded CLI output from `src-tauri/tests/fixtures/`. A missing fixture for a tested CLI version fails the test.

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
