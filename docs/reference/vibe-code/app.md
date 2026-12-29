# vibe-code reference study: everything except the CLI protocols

> Source: [vibe-code](https://github.com/adam-hanna/vibe-code) (MIT, same owner), commit `1cf7236` (20 Nov 2026). Date of study: 3 Dec 2026. These findings are evidence to confirm in M0. They are not tested facts for this app.

All paths are relative to the vibe-code repo root. I only read files; nothing was built or run.

## 1. Process architecture

**Three kinds of process** (`app/src-tauri/src/lib.rs:3-15`):

| process | owns |
|---|---|
| Rust (Tauri) | "window, tray, single instance, spawning and relaying" |
| Node "host" | `orchestrate()`, the agents, the sessions, run state |
| webview | "the screens, and nothing it cannot re-derive from an event" |

- **Who spawns the agent CLIs:** the Node host, through `node:child_process` (`src/proc.ts:342`). Rust never spawns `claude` or `codex`.
- **Why split this way:** the core pre-existed as a Node CLI. "It cannot run in a webview and it cannot run in Rust, so every line of judgement about a run stays on the Node side" (`lib.rs:12-15`). The app and the CLI are "two front ends over one core"; both call the same `main()` (`docs/agents/processes.md:8-16`).
- **The rule the split enforces:** "The moment Rust decides something about a run there are two definitions of a legal run" (`processes.md:23-24`).
- **Several Node processes, not one** (#246): a long-lived service host (reads, config writes, pilot chat, commands) plus one run host per invoke, closed after its `result` (`processes.md:26-36`, `host.rs:282-289`). The reason given is that `cancel.ts`, `prompts.ts` and `lock.ts` hold per-process latches, so "a second process, never a second run inside one process".
- **Rust to Node transport:** NDJSON over stdio. "Transport is stdio, not a localhost socket… this crate should not grow a port, an allocation strategy and an auth story in order to talk to itself" (`lib.rs:17-22`).
  - "stdout is the protocol; stderr is the prose" (`updater-and-host-lifecycle.md:133-135`); `installProtocolStdout` redirects `console.log` to stderr first (`src/serve.ts:1213-1226`).
  - Rust parses one thing only: whether a stdout line is JSON (`host.rs:827-861`). An unparseable line is logged, never dropped.
- **Window to Rust:** Tauri commands `host_start`, `host_send`, `host_status` (`host.rs:1181-1205`) and events `host://frame`, `host://log`, `host://exit` (`host.rs:67-73`). Every event is wrapped with the host handle the window chose before the spawn, because early frames precede any run id (`processes.md:42-49`).
- **Startup race:** the service host starts in `setup`, before a webview exists, and "Tauri events emitted with no listener are simply gone". So the `ready` frame is cached and served through `host_status` (`host.rs:162-168`), and the frontend has `catchEarly()` (`app/src/host.ts:803-807`).
- **Frontend owns:** rendering, a pure reducer over frames, and UI preferences. `app/src/host.ts:17-20`: "It re-derives nothing."
- **Shutdown:** Rust closes the host's stdin; the host treats that as "the supervisor has gone" and exits with code 70, leaving the run resumable (`src/serve.ts:1270-1315`). Rust kills after a 5-second ceiling (`host.rs:75-87`, `1108-1152`).
- **Window close hides, it does not quit** (`lib.rs:265-273`). Tray Quit asks for confirmation when runs are live (`lib.rs:67-90`).

**Not done:** no socket, no HTTP server, no state in Rust beyond the host set, and no MCP server hosted by the app. `src/mcp.ts` only decides which MCP servers the CLI children may reach.

## 2. Child process lifecycle on macOS/Unix

- **Agent CLIs** (`src/proc.ts:321-491`):
  - Spawned with piped stdio and `shell: false` (except a Windows `.cmd` shim); the prompt goes over stdin.
  - Killed with a single `child.kill('SIGKILL')` on timeout, cancel or abort (`proc.ts:414, 435, 462`).
  - No process group, no SIGTERM step and no escalation for agent children.
  - The promise settles at the kill, not at `close`, and the kill is unregistered on every exit path: "a stale entry is a kill aimed at a pid the OS may have handed to somebody else by then" (`proc.ts:398-400`).
- **Cancel is a module-level latch** (`src/cancel.ts:15-48`):
  - Only children marked `interruptible` (the two agent adapters) die.
  - `git` and the user's test command are never killed: "Killing `git commit` mid-write leaves an index a later resume has to recover from."
  - Once latched, the next agent child refuses to start (`proc.ts:328-339`).
- **The user's verification command is the one place with real tree-kill** (`src/verify.ts:502-625`):
  - POSIX: `spawn('/bin/sh', ['-c', cmd], {detached: true})` so the shell leads a group, then `process.kill(-group, 'SIGKILL')`.
  - "A group's id cannot be reused while any member lives… No pid is signalled by itself" (`verify.ts:586-589`).
  - On Linux only, a per-run token in the environment is searched in `/proc/*/environ` to catch `setsid` escapees.
  - On macOS an escapee is reported as `escaped` after a 5-second grace (`verify.ts:570-575, 596-598`).
  - Because the group leaves the terminal's foreground, SIGINT, SIGQUIT and SIGHUP are forwarded to it (`verify.ts:659-704`).
  - Windows uses `taskkill /T /F`.
- **Dev-server commands** (`src/commands.ts:113-190, 644-667`):
  - Spawned detached, writing to a log file, so they survive a relaunch (not on Windows).
  - Stopped with `SIGTERM` to the group.
  - Re-adoption after relaunch guards pid reuse by comparing `ps -o lstart=` with the recorded start, within 5 seconds (`commands.ts:149-180`).
- **Host supervision in Rust** (`host.rs:740-895`):
  - One reader thread per stream; the stdout thread also reaps.
  - An entry stays in the set until `try_wait` reports an exit; "a `try_wait` that failed is never taken for an exit" (`host.rs:515-520`).
  - The grace kill checks the same pid, not merely the same handle (`host.rs:1036-1038`).
- **Orphans after a crash** (`app/src-tauri/src/reaper.rs`):
  - Windows: a Job Object with `KILL_ON_JOB_CLOSE`.
  - macOS/Linux: nothing. `reaper.rs:152-176`: "No mechanism, and it says so rather than pretending… the host is running and nothing will clean it up."
  - It records why `PR_SET_PDEATHSIG` was not used: it "fires when the parent THREAD exits rather than the parent process, a well-known footgun in a runtime with a thread pool".
  - On abandon the host deliberately does not kill `claude`/`codex` (`serve.ts:1301-1303`).
  - "The orphan is not idle… It keeps spending against a ceiling nobody is watching" (`reaper.rs:9-13`).
- **No startup sweep of orphaned agent processes.** The crash story is a lock file, not process cleanup (section 4).
- **Windows-specific lessons:**
  - `DETACHED_PROCESS`, not `CREATE_NO_WINDOW`: a console teardown delivered SIGHUP to Node and killed a run (`host.rs:25-62`).
  - A child killed from outside shows no signal (`core-and-window.md:363-368`).

## 3. Shell environment and CLI discovery

**Login-shell environment** (`app/src-tauri/src/shellenv.rs`). The problem, at `shellenv.rs:3-9`: a launcher-started app has "no `GH_TOKEN`… no `SSH_AUTH_SOCK`… and a `PATH` without nvm".

How it works:
- Runs `$SHELL -l -i -c "printf MARK; env -0; printf MARK"` once per host start and passes the result as the host's environment (`shellenv.rs:57-76`, `host.rs:655-667`).
- When `SHELL` is unset, it reads the shell from `getpwuid` rather than falling to `/bin/sh`: "an app launchd starts on macOS may have none" (`shellenv.rs:145-164`).
- App-owned variables are applied after the shell's, "so an rc file cannot replace them" (`host.rs:426-427`).
- `VIBE_NO_SHELL_ENV` is the opt-out.

Documented failure modes:
- **rc files print junk** (banners, clear-screen escapes), so only the bytes between the markers are read, NUL-separated (`shellenv.rs:18-20`).
- **A marker can appear inside a value.** dash exports `_=<marker>`: "the first CI run, on ubuntu-22.04, got 57 of its variables and no PATH" (`shellenv.rs:256-260`). The closing marker must follow a NUL.
- **A slow or hung rc** is bounded by a 10-second timeout, then the app's own env is used and logged (`shellenv.rs:41-46`).
- **A daemon started by rc holds the pipe open**, so the reader watches for the closing marker, not EOF (`shellenv.rs:78-80`).
- **Interactive bash from a backgrounded app** stopped the whole process group with SIGTTIN: "that froze the window, every host and the run in flight". The fix is `setsid()` in `pre_exec` (`shellenv.rs:28-34, 121-143`).
- **Values are never logged**, only the count and the shell (`shellenv.rs:25-27`).

**Binary resolution** (`src/proc.ts:48-117`, `src/clipaths.ts`, `src/hosttools.ts`):
- Order: env var (`VIBE_CLAUDE_BIN`, `VIBE_CODEX_BIN`, `VIBE_GIT_BIN`), then the machine-level setting `cli.claude` / `cli.codex`, then `which`, then a fallback list.
- Fallbacks include `~/.local/bin/claude`, `/usr/local/bin/…` and `/opt/homebrew/bin/node` (`src/claude.ts:25-30`, `hosttools.ts:11-25`).
- On POSIX the PATH hit wins over fallbacks. The reverse order once made `/usr/bin/node` beat nvm's Node and a green suite failed (`proc.ts:90-98`).
- A configured path that does not exist throws rather than falling through: "a person who typed a path meant that one" (`clipaths.ts:72-94`).
- The CLI path setting is refused in a committed project file: "a repository choosing what runs on your machine" (`clipaths.ts:23-26`).
- `node` is not discovered; it is bundled as a sidecar (`host.rs:484-513`).

## 4. Persistence

- **No SQLite and no database anywhere.** Everything is JSON files.
- **Per-run state** lives in the target repo at `<repo>/.vibe/runs/<run-id>/`: `state.json`, `run.lock`, `ending.json`, `transcript.log` and artifacts. `.vibe/.gitignore` containing `*` makes it self-ignoring (`AGENTS.md:389-391`).
- **Atomic write** (`src/run.ts:953-1014`):
  - Write `name.<pid>.tmp`, then `renameSync`. A kill inside the old truncate-then-write "left a half-written state.json, and the run could only be resumed by hand (#77)".
  - The pid in the temp name stops two writers sharing a temp file.
  - "`fsync` is deliberately out of scope… claiming a durability that is not there is worse than not claiming it."
  - `state.json` reaches about 96 KB and holds the whole event log, so heartbeat writes are throttled to one per 5 seconds (`run.ts:1017-1022`).
- **Lock** (`src/lock.ts`):
  - `run.lock` is JSON `{pid, host, startedAt, id, token}`. "The lock is a refusal, not a mutex" (`lock.ts:26-29`).
  - Liveness is four-valued: `running`, `interrupted`, `not-running`, `unknown`.
  - Only `ENOENT` means absent; an unreadable lock is `unknown` and refuses (`lock.ts:109-118`).
  - Only `ESRCH` means dead (`lock.ts:186-213`).
  - The token makes release safe against a `--force` takeover (`lock.ts:38-44, 433-438`).
  - "Pid reuse is real and is not solved here… the safe direction" (`lock.ts:195-201`).
  - There is no SIGINT handler, on purpose (`lock.ts:381-385`).
- **Ending stamp** (`src/ending.ts:14-39`): the process writes `ending.json` on its way out. A dead pid with no stamp means "something terminated it without running a line of its code". It is a separate file because "A torn `ending.json` costs this finding; a torn `state.json` costs the run."
- **Reading state back** (`src/stored.ts:71-110`): field-by-field validation, never a cast. "Repair what is only a record; refuse what is a promise" (budget counters are promises).
- **Resume after a crash:**
  - The lock reads `interrupted`, and `vibe resume` or the window's take-back re-enters at the last checkpoint.
  - "only the turn in flight is redone" (`processes.md:165-166`).
  - The window offers take-back only for `interrupted` or `unknown`, never `running` (`core-and-window.md:355-362`).
  - A second run in the same checkout is refused, with a double look to close the race (`src/worktree.ts:355-412`, `processes.md:181-212`).
- **App data** (chats, window memory, command logs):
  - Stored under Tauri's `app_data_dir()`, passed to the service host only as `VIBE_APP_DATA` (`host.rs:668-674`).
  - One file per key, named by SHA-256 of the key, written by temp+rename (`src/chatstore.ts:53-97`).
  - Other locations: logs in `app_log_dir()/vibe-desktop.log` (`applog.rs:88-92`); global config in `~/.config/vibe/config.json` or `%APPDATA%\vibe` (`src/config.ts:1306-1324`); `remote.json` is Rust's own file.
  - The only concrete path the docs print is Windows (`updater-and-host-lifecycle.md:143`); macOS paths are whatever Tauri resolves for `dev.vibecode.desktop`.
- **Why not `localStorage`:** WebKit's 5 MiB quota. "every save failed, the window caught the failure and said nothing… for three days every reply lived only in memory" (`chatstore.ts:8-14`). After cleanup the backing sqlite file never shrank, so "the app looked factory-reset with all eleven keys still on disk" (`chatstore.ts:36-43`).
- **Multi-client sync:** every write is announced with a `changed` frame carrying no value; clients re-read (`core-and-window.md:133-145`).
- **Secrets:** OS keychain via `keyring`. The window can set and check a key but never read it (`lib.rs:139-147`).

## 5. Git worktrees

- **Location:** `<repo>/.worktrees/<run-id>`, inside the repo because "a sibling directory is a write outside the tree somebody pointed at" (`src/worktree.ts:80-94`). `.worktrees/.gitignore` with `*` is written, never overwriting an existing file (`worktree.ts:109-121`).
- **Home versus work directory** (`run-worktrees.md:15-32`): the archive, lock and history stay in the main checkout; only work happens in the worktree. "Putting the archive in the worktree was the obvious shape and is the wrong one", because `git worktree remove` takes it along.
- **Store the decision, derive the path:** `state.worktree` is a boolean, written in the first state write (`run-worktrees.md:36-42`).
- **Creation** (`worktree.ts:160-234`):
  - `git worktree add --detach <dir> refs/heads/<branch>`, with the branch ref created first. A single function, `runBranch`, names the branch.
  - Alternatively a user setup script runs via `/bin/sh -c`, told `VIBE_WORKTREE`, `VIBE_REPO`, `VIBE_RUN_ID` and `VIBE_BRANCH` as env vars, "because a path pasted into a shell line breaks on a space" (`run-worktrees.md:70-72`).
  - It is idempotent by asking "is this a working tree" rather than "does the directory exist", and it re-checks after a script reports success.
  - It refuses before the first turn: "that run spent 30M tokens before the review phase discovered its own directory could not host it" (`run-worktrees.md:119-125`).
- **Branch naming:** `vibe/<run-id>` by default (`git.branchPrefix`), or `--branch`, validated with `git check-ref-format --branch`; an existing branch is refused (`run-worktrees.md:48-57`). Human branches are `feat/<issue>-<slug>`, `fix/<issue>-<slug>`, `docs/<slug>`, `release/<version>` (`AGENTS.md:300-306`).
- **Base ref** (`run-worktrees.md:74-109`): a run once started from a stale tip. The base is now resolved once and fetched first; "A fetch that fails… refuses the run — there is no fallback". "Refuse, never move": HEAD differing from the branch commit is an escalation. The start sha is recorded.
- **Dirty trees:**
  - Without a worktree, a dirty tree only warns: "they will be swept into the first commit" (`src/orchestrator.ts:3963-3964`).
  - A dirty tree whose base is not HEAD is refused (`src/cli.ts:2674-2681`).
  - `commitAll` uses `git add -A -- .` and checks what is staged.
  - A `:(exclude).vibe` pathspec once failed the commit "after the implementation had already been paid for" (`src/git.ts:585-605`).
- **Cleanup: none is automated.** "Nothing deletes them and nothing pretends to" (`run-worktrees.md:139-143`).
  - Measured cost: two worktrees' Rust `target` directories were 9.07 GB (`worktree-cleanup.md:16-21`).
  - "`git branch --merged develop` says *no* for every squash-merged branch" (`worktree-cleanup.md:40-45`).
- **Off by default:** a bare worktree has no dependencies installed, so tests cannot run in it (`run-worktrees.md:132-137`).

## 6. Frontend

- **Stack** (`app/package.json`): React 19, Vite 7, TypeScript 7, Tailwind 4 via `@tailwindcss/vite`, `radix-ui`, shadcn-style components copied into `app/src/ui/`, `cmdk`, `lucide-react`, `react-resizable-panels`, `class-variance-authority`, `clsx`, `tailwind-merge`, `react-markdown` with `remark-gfm`, and self-hosted fonts via `@fontsource-variable`.
- **No state library.** A pure reducer `reduce(run, frame, at)` in `app/src/cockpit/model.ts` is "the only file in the app with logic, and it is pure on purpose" (`model.ts:5-18`). A list of live runs each folds through it (`app/src/cockpit/hosts.ts`), with "One writer each, ref first" (`processes.md:109-112`). `useSyncExternalStore` backs a synchronous cache that is loaded before mount (`app/src/memory.ts:20-27`).
- **Event path:** `listen('host://frame')` → `connect()` in `app/src/host.ts:891-919` → routed by handle → reducer. Branching is on stable narration ids, never on English (`model.ts:15-18`). The transport is abstracted in `app/src/transport.ts` so a phone build can swap it.
- **Styling:** `app/src/design/tokens.css` is the only file allowed a hex value; `theme.css` maps the tokens into Tailwind. There are dark and light palettes. `node scripts/contrast.mjs` is a dependency-free gate (`app-build.md:87-104`). A tailwind-merge trap is recorded: it "read `text-label` as a colour and silently dropped the `text-on-accent` before it".
- **Markdown** (`app/src/design/Markdown.tsx:30-38`): no raw HTML (no `rehype-raw`); links are rendered as text with the address beside them, because a click "navigates the whole app window away from the cockpit, with no back button"; images become alt text. There is no extra sanitiser library.
- **Layout:** `app/src/cockpit/` (run screens and logic), `pilot/` (chat), `shell/` (activity bar, status bar, palette), `design/`, `ui/`, `lib/`, `phone/`, `remote/`.
- **Tests:** vitest with no jsdom; "Every decision… is a pure function… with a test beside it, because the app has no jsdom" (`processes.md:85-86`). There are 131 co-located `*.test.ts` files. Several read source files as text to pin cross-package contracts, for example `app/src/pilot/keys.test.ts` pins the exact Tauri command list. CSS content is checked in `contrast.mjs` because "vitest stubs a CSS import to the empty string" (`app-build.md:110-113`).
- **Not done:** no component or DOM tests, no end-to-end tests, no router.

## 7. Tauri setup and security

- **Versions** (`app/src-tauri/Cargo.toml`): `tauri = "2"` with `tray-icon`; plugins `single-instance` 2, `dialog` 2, `updater ~2.12`, `autostart ~2.5`. The npm side pins `@tauri-apps/api ~2.11.1`.
- **Capabilities** (`app/src-tauri/capabilities/default.json`): exactly `core:default` and `dialog:allow-open`. There is no shell, fs, http, updater or process permission for the window. "No Tauri command takes a program name, and none ever should: a window that could spawn is a window whose renderer can spawn" (`processes.md:253-256`).
- **CSP** (`tauri.conf.json`): `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self' ipc: http://ipc.localhost`.
- **Network:** the webview has none; Rust makes the calls (`ureq` with rustls, plus the updater).
- **Single instance:** registered first; a second launch raises the window (`lib.rs:108-118`). A recorded trap: a fresh build launched beside an installed copy raises the old one, so the build stamp is shown in diagnostics (`host.rs:122-132`).
- **Tray:** Open and Quit (`lib.rs:229-254`). The window starts `visible: false` and is shown from `setup`.
- **Updater** (`updater-and-host-lifecycle.md:8-87`):
  - Driven from Rust only, through `update_check` and `update_install`.
  - Fetches `latest.json` from GitHub Releases, verified with a minisign public key in the config.
  - Checks at launch and every 6 hours.
  - Freezes new runs and stops every host before installing.
  - `restart()` must be called off the main thread, or single-instance finds the old process.
- **Logging** (`applog.rs:10-30`): one append-only file, flushed per line ("the lines that matter most are the last ones before a crash"), never rotated, best-effort. Nothing from the chat stream goes in, because "OpenAI's 401 does [quote the key], in full".
- **Host status carries an `uncontained` reason** for platforms with no orphan containment (`host.rs:191-193`).

## 8. Build, signing, release, CI

- **Build:** `npm run app:build` runs `app/scripts/app-build.mjs`, which runs `tauri build`. `beforeBuildCommand` runs `vite build` and `stage:sidecar`, which stages a Node runtime as `externalBin` (about 92 MB) and the compiled core as a resource (`app/scripts/stage-sidecar.mjs:1-20`).
- **Always verify from a real bundle** (`app-build.md:8-20`): "`cargo build --release` is still a dev build", loading `devUrl`, so "the window opens, nothing invokes, nothing logs".
- **macOS:**
  - One universal bundle built on `macos-14` with `--target universal-apple-darwin` (`releases.md:19-36`).
  - Ad-hoc signed by default (`signingIdentity: "-"`).
  - Developer ID signing and notarization are wired but optional, driven by `APPLE_*` secrets (`release.yml:57-79`). The doc calls the macOS update path "unproven" (`updater-and-host-lifecycle.md:82-84`).
  - An empty secret must not be exported, or it replaces `"-"` with nothing (`release.yml:67-69`).
- **Hardened-runtime trap:** the bundled `node` "dies with SIGTRAP… on its first line of JavaScript" without `com.apple.security.cs.allow-jit`. "v1.6.0 shipped that way", and "`node --version` still works… so it proves nothing" (`app-build.md:29-44`). `Entitlements.plist` grants only that. The release job now starts the real host from the built `.app`, natively and under Rosetta, and fails unless it prints `ready`.
- **Release flow** (`AGENTS.md:416-462`, `release.yml:1-55`):
  - A `v*` tag builds Windows, macOS and Linux bundles plus phone apps into one draft release.
  - Outputs include stable-named installer copies, `latest.json`, build-provenance attestations and `SHA256SUMS`.
  - A person installs the draft, then publishes it. `npm publish` is manual.
- **Irreplaceable keys:** the updater signing key and the Android keystore (`releases.md:15-17`).
- **CI** (`.github/workflows/ci.yml`):
  - Three jobs on `ubuntu-22.04` with Node 22: core (typecheck and `npm test`), app (typecheck, vitest, contrast), rust (`cargo test`).
  - Runs only on push or PR into `main`, and by hand. It does not run on `develop`: "Actions minutes are a budget".
- **Not done:** no linter, no formatter, no tests on macOS or Windows in CI (`AGENTS.md:90-106`). The only macOS CI is the release-time bundle smoke check.

## 9. Testing approach

- **Core:** `node:test` with `node:assert/strict`, against compiled `dist/`. There are 292 files in `tests/`, one per concern, named for the concern (`AGENTS.md:222-224`).
- **Runner** (`scripts/test.mjs`):
  - Switches off the global config layer.
  - Points `TMPDIR`, `TMP` and `TEMP` at one root that it deletes afterwards.
  - Uses an empty `GIT_TEMPLATE_DIR`.
  - Sweeps roots left by dead pids.
  - Fails the run if the suite leaks into the real temp directory.
  - Origin: about 1,600 temp directories per run filled a tmpfs, then "failed 673 tests with `ENOSPC`, which looks like a broken suite rather than a full disk" (`AGENTS.md:41-47`).
- **Fake CLIs:**
  - `tests/fixtures/cli/<cli>-<version>/{meta.json, stdout.jsonl}` hold the recorded stdout of one real turn per tested CLI version, replayed through the real parsers (`tests/cli-fixtures-contract.test.ts:15-29`).
  - Recorded by hand with `scripts/record-cli-fixtures.mjs`; a missing fixture fails.
  - The CLI path env vars are pointed at `process.execPath`.
  - Other seams: `RunFn` injection (`src/proc.ts:303-311`), `tests/helpers/fake-transport.ts`, `stub-server.ts`, and `loop-harness.ts` (the whole loop with injected agents but real git, `AGENTS.md:282-291`).
- **Rust:** about 327 `#[test]`s. `host.rs` has a `Relay` trait so the host set runs "against real child processes with no window at all" (`host.rs:254-263`). `shellenv.rs` re-executes the test binary under a pty to reproduce the SIGTTIN freeze. Scratch directories live under `target/`.
- **Live gates:** none. Real agents are never invoked by any suite; there is no `LIVE` flag. The only skip is `VIBE_CLI_FIXTURES=pending`.
- **Rules learned the hard way** (`AGENTS.md:226-280`):
  - Never edit a test to make it pass without saying which of two cases it was.
  - No wall-clock fixtures.
  - A wait on a child is a poll with a deadline that says which way it failed: "Raising the timeout is not the fix".
  - Never-exiting children are stopped in `t.after`: "an ordinary assertion failure arrived as a hang".
  - Fixtures capture stderr.
  - A dead pid is injected, not obtained (`lock.ts:156-182`).

## 10. Agent-facing project conventions

- **`CLAUDE.md`** is a 12-line real file (not a symlink) that points at AGENTS.md and ends with the import line `@AGENTS.md`: "there is no second copy to drift" (`CLAUDE.md:9-12`).
- **AGENTS.md is kept small on purpose:** "Claude Code warns above 40k characters and Codex reads only the first 32 KiB" (`AGENTS.md:166-170`). Per-area notes live in `docs/agents/*.md`, are not auto-loaded, and carry the rule "Before changing an area, read its note; when the code moves, the note moves with it in the same PR". `repo-map.md` gives one line per file.
- **Branching:**
  - `develop` is the default; `main` receives release merges only.
  - "Never stack a PR on another feature branch" (`AGENTS.md:308-312`).
  - PRs are squash-merged, except the main-to-develop back-merge, which must be a merge commit. Squashing it once caused conflicts in 47 files (`AGENTS.md:452-457`).
- **Issue linking** (`AGENTS.md:316-332`):
  - `Closes #N` works only on PRs into the default branch.
  - "Repeat the keyword before every number… the release of 1.1.0 named sixteen issues and closed zero."
  - The issue's milestone says which release it shipped in.
  - Release PRs use `Refs #N`.
- **Commits:** imperative, describing the behaviour change (`AGENTS.md:334-336`).
- **Worktree per issue** under `.worktrees/`, with a manual cleanup checklist (`AGENTS.md:338-414`).
- **Code and comment style** (`AGENTS.md:188-218`): strict tsconfig; no `any`; "Never invent a number"; "Comments explain *why*, and cite the run that taught it… they are the institutional memory"; "Fail closed".
- **`REVIEW.md`** is the rubric for review agents, with severity floors: an invented number is P1, editing a test into green is P1, stripped "why" comments are a finding, and a finding must cite file and line.
- **Other patterns:** "Settled decisions — do not re-litigate" (`AGENTS.md:467-497`); "Groundwork ships separately, with no behaviour change"; a `tests/docs-drift.test.ts` guard.
- **Not present:** issue or PR templates, CODEOWNERS, any mention of GitHub Projects, commit-message tooling. The docs mention no required human review step; the gates are run locally.

## 11. Dependencies worth knowing

**Rust** (`app/src-tauri/Cargo.toml`, reasons from its comments):

| crate | reason given |
|---|---|
| `tauri-plugin-updater ~2.12` | pinned to a minor because its reqwest client moves with minors, and 2.13 "would move the whole tauri stack" |
| `tauri-plugin-autostart ~2.5` | same pin reason |
| `tauri-plugin-dialog` | only `allow-open` is granted |
| `keyring 3` (`apple-native`, `windows-native`, `sync-secret-service`) | native stores only: "a fallback would put the key on disk" |
| `ureq 3.2` (rustls, json) | blocking HTTP client for the vendor adapters |
| `keepawake 0.6` | sleep inhibitor, called only from its own thread |
| `chrono` (no default features) | one timestamp format shared with the transcript |
| `libc` (unix) | `setsid`, `getpwuid` |
| `windows-sys` | "three raw calls do not need the safe wrapper's weight" |
| `tokio` | present only because iroh and Tauri bring it |
| `iroh`, `iroh-base`, `qrcode`, `subtle`, `getrandom` | the phone remote |

- Process supervision uses `std::process` and `std::thread`, not tokio.
- `rust-version = "1.91"`, raised for iroh.

**npm:**
- The core has zero runtime dependencies, pinned by a test (`processes.md:229-230`). Dev dependencies are `typescript ^7`, `tsc-alias` and `@types/node`.
- The app's dependencies are listed in section 6.
- `docs/` is a separate VitePress package.
- Build scripts are "all dependency-free" (`repo-map.md:155`).

## Carry over directly

- **`app/src-tauri/src/shellenv.rs`**: the whole login-shell probe (markers, `env -0`, NUL-anchored close, timeout, `setsid`, `getpwuid` fallback, count-only logging) and its tests. It is already Rust and macOS-first.
- **`app/src-tauri/src/applog.rs`**: append-only, per-line-flushed log in `app_log_dir`, with the `open_at(dir)` test seam and the per-thread `heard` test recorder.
- **`app/src-tauri/capabilities/default.json`, the CSP in `tauri.conf.json`, and the `lib.rs` command-list discipline**: no shell or fs permission, no command that takes a program name, and a test pinning the handler list (`app/src/pilot/keys.test.ts`).
- **`lib.rs` window lifecycle**: single-instance registered first, hide on close, tray Quit with confirmation, `RunEvent::Exit` as the backstop, window `visible: false` until setup.
- **`host.rs` supervision patterns**, applied to agent children: a `Relay` trait seam for tests, entries kept until a reported exit, "a failed `try_wait` is not an exit", a pid-checked grace kill, stdin close first then a kill ceiling, and a cached `ready`/status for a late window.
- **`src/verify.ts:502-625`** process-group kill (port to `Command::process_group(0)` plus `killpg`), and **`src/commands.ts:149-180`** pid+start-time identity check. These are the pieces to use for agent children.
- **`src/proc.ts:48-117` and `src/clipaths.ts`**: the resolution order (env var, machine setting, PATH, fallbacks; POSIX PATH hit wins; a configured-but-missing path throws).
- **`src/worktree.ts` and `docs/agents/run-worktrees.md`**: `.worktrees/<id>` with a self-ignore file, detached add at an explicit ref, a single branch-name function, a "usable" check before and after, refusal before any spend, store-decision-derive-path, and state kept outside the worktree.
- **`app/src/design/Markdown.tsx`**, the `tokens.css` / `theme.css` split, and `app/scripts/contrast.mjs`.
- **`app/src/cockpit/model.ts` approach**: a pure reducer over typed events with stable ids, tested without a DOM.
- **`Entitlements.plist` and the release-time "start the real thing from the built `.app`" check** (only relevant if you bundle a JIT runtime), and `build.rs`'s build stamp.
- **`scripts/test.mjs`** sandboxing ideas (owned temp root, empty git template, pid-stamped sweep) and the recorded-CLI-fixture contract test (`tests/cli-fixtures-contract.test.ts`, `scripts/record-cli-fixtures.mjs`).
- **`CLAUDE.md` importing `AGENTS.md`**, the `docs/agents/` one-note-per-area layout with `repo-map.md`, `REVIEW.md` as a rubric, and the `Closes`/milestone/back-merge rules.

## Carry over as ideas only

- **The Node host, sidecar staging, NDJSON relay, service host plus run hosts and handle envelope.** These exist because the core is Node. A Rust core removes the layer, but the invariants remain: one owner of run judgement, the UI re-derives nothing, and prose and protocol are never mixed on one stream.
- **`run.lock`, `ending.json` and four-valued liveness (`src/lock.ts`, `src/ending.ts`).** These are built for several processes sharing a directory. With one process and SQLite you need the equivalent for agent children: a record of pid plus start time per child, and an "ended under our control" marker so a crash is distinguishable on next launch.
- **`saveState` / `writeAtomic` and `src/stored.ts`.** SQLite transactions replace them, but "repair records, refuse promises" and "validate on read, never cast" still apply to rows and migrations.
- **`src/chatstore.ts` file-per-key memory and the `changed` announce-and-re-read sync.** The lesson is to keep nothing durable in webview storage.
- **`src/cancel.ts` module latch.** It is safe only under one-run-per-process; a multi-agent single process needs per-agent cancellation tokens. Keep the "which children a stop may kill" distinction.
- **`reaper.rs`.** It is Windows-only. The planned app needs its own macOS answer, which vibe-code explicitly does not have.
- **The updater flow (`update.rs`).** The "freeze new work, confirm, stop children, then install, off the main thread" sequencing is reusable; the code is tied to the host set.
- **The single-checkout refusal (`sameRepositoryRefusal`).** With mandatory per-agent worktrees it reduces to "never two agents in one tree".
- **The phone remote (`app/remote`, `app/mobile`, iroh)** and the `transport.ts` swap.

## Warnings

- **macOS has no orphan containment and agent kills are not tree-kills.** An app crash leaves `claude`/`codex` running and spending (`reaper.rs:9-13, 152-176`; `serve.ts:1301-1303`). Agent children get one SIGKILL to one pid (`proc.ts:414`). Design process groups, a startup sweep and pid identity checks from day one.
- **Never signal a bare pid that may have been reaped** (`verify.ts:586-589`, `proc.ts:398-400`, `commands.ts:149-165`).
- **Never keep product data in webview `localStorage`.** It silently lost three days of chats, then made the app look factory-reset (`src/chatstore.ts:8-14, 36-43`).
- **Hardened-runtime and JIT:** v1.6.0 shipped a macOS app that could not start, and `--version` checks proved nothing (`app-build.md:29-44`). Smoke-test the real bundle in the release job.
- **`cargo build --release` is not a Tauri release build** (`app-build.md:15-20`).
- **Login-shell probing can freeze the app.** Interactive bash without `setsid` caused SIGTTIN (`shellenv.rs:28-34`); markers inside values lost PATH (`shellenv.rs:256-260`).
- **Tauri events before the webview listens are lost** (`host.rs:162-168`).
- **Truncate-then-write state files corrupt on kill** (`run.ts:956-960`). An unreadable lock or state must never be read as "absent" (`lock.ts:109-118`).
- **A cost ceiling checked only between turns cannot stop a runaway turn.** 8.8M tokens were spent uncharged when the host died (`core-and-window.md:241-253`).
- **A quit that waits for "the turn to finish" never finishes within the grace.** Every quit became a kill until #206 (`updater-and-host-lifecycle.md:109-124`).
- **Worktrees:** a bare worktree cannot run tests without a setup step; disk grows by gigabytes with no automatic cleanup; `git branch --merged` lies under squash merges; state kept inside a worktree is destroyed on prune (`run-worktrees.md:27-32, 132-143`; `worktree-cleanup.md`).
- **Validate the work directory before spending.** One run spent 30M tokens before discovering its directory was unusable (`worktree.ts:149-153`). A stale base ref silently started a run from the wrong commit (`run-worktrees.md:74-77`).
- **Never pass model-authored text to a shell**; use env vars, not string substitution, for paths (`worktree.ts:239-250`).
- **Vendor error text can contain API keys.** Redact child output and keep it out of durable logs (`applog.rs:18-22`, `proc.ts:16-19`).
- **Updater signing keys are irreplaceable** (`releases.md:15-17`). Pin Tauri plugin minors together with the `tauri` and `@tauri-apps/api` versions (`Cargo.toml` comments).
- **Process hygiene:** stacked PRs stranded a fix (`AGENTS.md:308-312`); `Closes #1, #2` closes only the first; squashing the back-merge cost 47 conflicts; CI that skips the default branch makes local gates mandatory; a hand-kept allow-list "is how the leak came back the first time" (`AGENTS.md:65-66`).
- **Test flakiness sources that cost cycles:** fixed sleeps, cleanup at the end of a test body, `stdio: 'ignore'` in fixtures, hard-coded timestamps, and obtaining a "dead pid" from the OS (`AGENTS.md:241-280`, `lock.ts:156-182`).
