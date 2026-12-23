# Windows

This document describes how the app runs on native Windows. The owner asked for the Windows build on 23 December 2026. Before that date, Windows was deferred (PRD 5, "Deferred: Windows and WSL").

The scope is native Windows only: the app and each CLI run as Windows programs. The launch environment `wsl:<distro>` of the PRD is not built.

## Status

- The app builds and starts on Windows 11 with `pnpm dev:app`.
- The core finds a native Claude Code install, reads its version and its login, and reads the model list from the real CLI.
- No live test ran on Windows. A live test costs real turns, and only the owner approves a run (`AGENTS.md`, "Live tests").
- Codex on Windows is not tested with the real CLI: the machine of the port has no native Codex install.
- The M0 spikes did not run on Windows. PRD 5 asks for them before a Windows release.

## What you need

- The Tauri prerequisites for Windows: the Microsoft C++ build tools and WebView2.
- Node 24, pnpm and rustup, as on each system.
- Git for Windows. The app uses it for the worktrees of the agents. The tests also use its `sh.exe` to run the fake CLI scripts.
- `cargo` on the `PATH` (`%USERPROFILE%\.cargo\bin`).

A git of Cygwin or MSYS2 does not work for the app: it writes paths such as `/cygdrive/c/...` into a worktree, and a Windows CLI cannot open them. The worktree manager skips such a git on the `PATH` and uses Git for Windows (`platform::uses_system_paths`, `platform::system_git`).

Check out the repository with Git for Windows. `.gitattributes` keeps LF line endings in each text file.

## Where the code is

All platform-specific code is in three files. No other file of the crate has a `cfg` on the system or `unsafe` code (`tests/architecture.rs` checks it).

| File | Content |
| --- | --- |
| `src-tauri/src/process/platform.rs` | The shared types (`ProcessIdentity`, `ProcessFacts`, `Signal`) and the functions that are the same on each system. It selects the system file. |
| `src-tauri/src/process/platform/unix.rs` | macOS and Linux. The code of the former `platform.rs`. |
| `src-tauri/src/process/platform/windows.rs` | Windows. |

Each system file gives the same public functions. The Windows file uses the crate `windows-sys`.

## Process cleanup

Windows has no signals, no sessions and no process groups that the core can use. The rule "child processes die with the core" (PRD 5, "Process cleanup") holds as follows.

| Unix | Windows |
| --- | --- |
| Identity: pid and start time | The pid and the creation time of the process (`GetProcessTimes`). A process that exited counts as gone, also while a handle keeps its pid. |
| Process group of the child | A job object for each child (`platform::spawn_group_leader`). The child starts suspended, goes into the job, and runs only after that. No process can leave the job. |
| `SIGKILL` to a process | `TerminateProcess` on a handle whose creation time was read from the same handle directly before. The exit code is 137. |
| `killpg` | `TerminateJobObject`. |
| The core dies (crash, kill) | The job has "kill on close", and only the core holds its handle. The kernel ends each member when the core ends. The watchdog and the startup sweep still run, and stop by identity each process that is left. |
| Graceful signal (`SIGTERM`, `SIGINT`) | None. `platform::signal` sends nothing for `Term` and `Int`. The stop procedure thus has no graceful step on Windows: a child ends by `TerminateProcess`. |
| `SIGTERM`, `SIGINT`, `SIGHUP` to the core | The console events (Ctrl+C, Ctrl+Break, close, logoff, shutdown) through `SetConsoleCtrlHandler`. An app with no console gets none: the window system ends it through the exit events of Tauri. |

The parent pid on Windows can name a process that is gone, or a newer process with the same pid. `platform::facts` gives the parent only when it lives and is older than the child.

Limits:

- A CLI gets no time to end by itself at a stop. Claude Code and Codex write their session files as they run, so a stop between two writes is the same case as a crash of the CLI. This is not tested with the real CLIs on Windows.
- A child that the core starts with no job (`platform::new_session`: the watchdog) does not die with the core. That is the purpose of the watchdog.

## The environment and the CLI discovery

- Windows has no login shell. The login-shell probe does not run (`platform::HAS_LOGIN_SHELL`). The agents get the environment of the app, less the route variables. This is not a failed probe: `probe_failed` stays false.
- Windows ignores the case of a variable name. `build_agent_env` makes each name upper case first, so that the removal of an API-key variable finds each spelling.
- The home directory is `HOME`, else `USERPROFILE` (`AgentEnv::home`).
- A CLI with the name `claude` can be `claude.exe`, `claude.cmd`, `claude.bat`, `claude.com` or `claude` (`platform::executable_names`). The fallback folders after `~/.local/bin` are `%APPDATA%\npm` and `%ProgramFiles%\nodejs`.
- npm installs a CLI as a command script (`claude.cmd`) that starts the real program. The process manager starts the real program itself (`platform::program_command`): the `.exe` that the script names, or `node.exe` with the `.js` file that the script names. No command interpreter runs between, because `cmd.exe` refuses or changes some arguments (a line break, a quote). The UI shows the path that the discovery found.
- A script with a `#!` line runs with its interpreter. `sh` and `bash` come from Git for Windows. The tests use this for the fake CLI scripts.

## Private files

Unix uses the modes 0600 and 0700. Windows uses a protected access control list with full access for three accounts: the user of the core, the system account and the administrators group. Nobody else has access.

- A private directory gives its list to each new file and folder in it.
- A new private file gets the list while it is empty, before the first byte.
- The database: the core makes an empty `-wal` and an empty `-shm` file with the private list before SQLite opens the database, because SQLite makes them with the list of the folder. In a data directory that the user chose and that is not private, a `-wal` or `-shm` that SQLite removes and makes again while the app runs has the list of that folder until the next start.
- A symbolic link or a junction at the path of a private file is refused.

## Paths

- `platform::canonicalize` gives the real path in the normal form (`C:\folder`). The standard library gives the form `\\?\C:\folder`, which git and the CLIs refuse. Do not call `std::fs::canonicalize` for a path that goes to git or to a CLI.
- A path such as `/work/repo` is not absolute on Windows.

## Commands

The commands of `AGENTS.md` work on Windows, from PowerShell or Git Bash:

```sh
pnpm --dir <worktree> install
pnpm --dir <worktree> dev:app
pnpm --dir <worktree> check
```

`test:rust` is a script (`scripts/test-rust.mjs`) that sets `AICHATROOMS_NO_LOGIN_SHELL=1`: the form `NAME=value command` does not work in the shell of Windows.

## Tests

The last run on Windows (23 December 2026, Windows 11, `pnpm test:rust --no-fail-fast`): 2807 tests passed, 0 failed, 1 ignored, in 55 test suites. The frontend tests (1860) pass, and clippy passes on each target. The live tests did not run live.

About 44 tests end early on Windows, each for one of these causes: the login-shell probe and the watched launcher (21 unit tests and 3 more that need the probe), `SIGTERM`, `SIGINT` and `SIGHUP` (9 tests of `process_cleanup` and `core_startup`), a zombie process, a `setsid` daemon, a FIFO file, file mode bits and a Unix path as text. A test with a symbolic link ends early only when Windows cannot make the link (no developer mode).

A test of a mechanism that only one system has asks a platform fact and ends early on the other system. It prints a line that starts with `skipped:`.

| Fact | Meaning |
| --- | --- |
| `platform::UNIX_PATHS` | `/work/repo` is an absolute path. |
| `platform::UNIX_PROCESSES` | Signals, sessions and process groups exist. |
| `platform::HAS_LOGIN_SHELL` | The login-shell probe and the watched launcher run. |
| `platform::posix_shell()` | The shell that runs a `#!/bin/sh` script, if one is installed. |

## Known limits and open points

1. **A stopped `git worktree add` gets no time to clean up.** git gets no graceful signal on Windows, so it leaves its half-made worktree with the lock "initializing", and sometimes a lock file of the branch. `undo_add` (`src-tauri/src/worktree/git.rs`) removes both: it uses `git worktree remove --force --force` when one `--force` fails, only for the worktree of its own add, and it removes the stale lock file of the branch of the plan. The same code runs on Unix after a kill of git. The test `an_add_over_its_limit_is_stopped_and_leaves_no_branch` proves the retry on Windows.
2. **No graceful stop of a CLI.** See "Process cleanup".
3. **The exit path through the console events has no test.** The tests of `SIGTERM`, `SIGINT` and `SIGHUP` end early on Windows.
4. **The time limit of a git run (10 s) can be too short** on a Windows machine with a high load: one test run gave "git did not end in time at status".
5. **`OFF_COMMAND` of the Codex driver is `/dev/null`.** Codex never starts a server that is off, so this is correct. On Windows the text means `\dev\null` on the current drive, which a normal user can often make. The risk exists only if a later Codex starts a server that is off.
6. **Codex with the real CLI is not tested on Windows.**
7. **The fake CLI scripts are slow on Windows.** Each one runs as two processes (the wrapper `bin\sh.exe` of Git for Windows, then `usr\bin\sh.exe`), and each tool start in a script takes about 0.3 s under load. Some driver tests thus use longer limits on Windows, and `codex_driver` runs at most 6 fake CLIs at the same time there.
8. **The Unix code of this change was not compiled.** The port was made on a Windows machine with no Unix build. The macOS and Linux jobs of CI are the first check of `platform/unix.rs` and of the tests on those systems.

### The live tests on Windows

Each live test file compiles on Windows and passes with no live variable (each live test prints "skipped"; the dry cases pass). No live test ran on Windows. These parts will fail or give weak results in a live run on Windows until someone ports them:

- **The approval guards** (`tests/live_common/guard.rs`) accept only paths that start with `/` and only `sh`, `bash` and `zsh` wrappers. This breaks the approval groups of `live_m3` and `live_m3_checks`, and `resume_faults` and `edit_count` of `live_m5`.
- **The scrubber** (`tests/live_common/record.rs`) replaces the home path as plain text only. A JSON record has the path with `\\`, and its patterns of temporary folders are for macOS. Check the leak report by hand before you share a result from Windows.
- **The recording wrappers** are bash scripts. They run under Git for Windows with the fake CLIs. `$$` is the MSYS pid, and `exec` of a real CLI that is an npm command script is not tested.
- **The filter and keys scripts** (`live_m5`, `live_m5_checks`) need bash and `/usr/bin/perl`, and compare the working directory as Unix text. The group `helper` of `live_m5` cannot pass.
- **The security and trust groups of `live_m4`** use a `#!/bin/sh` file as a stand-in MCP server and `touch` as a hook command.
- **`live_claude` test 1** compares the `--help` text with the recorded fixture byte for byte.
- **`GIT_CONFIG_GLOBAL=/dev/null`** in four files is not tested with Git for Windows.
- **The stamp of a settings file** has no change time and no file ID on Windows, so the guard "the settings files did not change" is weaker.
- **The owner step of `live_m3` (`adopt`)** and its docs use macOS paths.
