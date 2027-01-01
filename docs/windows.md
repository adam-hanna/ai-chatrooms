# Windows

This document describes how the app runs on native Windows. The owner asked for the Windows build on 23 December 2026. Before that date, Windows was deferred (PRD 5, "Deferred: Windows and WSL"). On 24 December 2026 the owner decided that the first release `v0.1.0` also ships a Windows installer, as a preview ("The release build" below). From 28 December 2026, it also ships a preview for Linux (`docs/design-m4.md`, section 11.5).

The scope is native Windows only: the app and each CLI run as Windows programs. The launch environment `wsl:<distro>` of the PRD is not built.

## Status

- The app builds and starts on Windows 11 with `pnpm dev:app`.
- The core finds a native Claude Code install, reads its version and its login, and reads the model list from the real CLI.
- The owner ran the app by hand on Windows with the real Claude Code and Codex CLIs, and saw no agent stop without a reason (owner statement of 28 December 2026). The Windows version, the build of the app and the way of the install are not known, and this repository has no record of the run.
- The automated tests on Windows use simulated CLIs. No live test of M1 to M5 ran on Windows. A live test costs real turns, and only the owner approves a run (`AGENTS.md`, "Live tests").
- Codex on Windows: the owner installed codex-cli 0.180.0 (not a tested version) on 23 December 2026. The core finds it and reads its version and its login. One check ran against the real CLI with no turn and no login: the trust keys ("Codex and the trust of a folder" below). No test covers another part of the Codex driver with the real CLI on Windows.
- The M0 spikes did not run on Windows. PRD 5 asks for them before a Windows release.
- Windows is a preview target of the first release: the release workflow builds, checks and attests a Windows installer ("The release build" below). The release notes and the documentation site (`site/install.md`) label it as a preview and unsigned, and name the run of the owner and the limits of the tests. The list "Not verified on Windows" below gives the limits of the preview, and what a full Windows release needs first.

## The release build

The job `windows` of `.github/workflows/release.yml` runs on the runner `windows-2025` (x64), with the toolchain steps of the Windows job of `ci.yml` and no cache:

- It runs `pnpm check:ci`, then `pnpm release:windows` (`tauri build --bundles nsis --target x86_64-pc-windows-msvc`).
- **The installer.** One NSIS setup program of Tauri, `AI-Chatrooms_<version>_x64-setup.exe`. It installs for the current user only (`bundle.windows.nsis.installMode: currentUser` in `src-tauri/tauri.conf.json`), in `%LOCALAPPDATA%\AI Chatrooms\`, and needs no administrator rights.
- **WebView2.** The mode `downloadBootstrapper` (`bundle.windows.webviewInstallMode`, the default of Tauri, set explicitly). When WebView2 is missing, the installer downloads the bootstrapper of Microsoft and runs it silently. This needs a network connection. Windows 11 has WebView2.
- **No signature.** No code signing certificate exists, so the installer and the app have no signature. Windows SmartScreen warns at the first start of the installer (`site/install.md`, "Windows (preview)").
- **The checks.** The job finds exactly one installer. The smoke test (`scripts/release-smoke-windows.mjs`) checks the product version of the installer, installs it silently in a temporary folder (`/S /D=<folder>`), finds the app and the uninstaller there, and checks the product version of the app when its file has one. It starts the app with a temporary data directory, a throwaway `HOME` and no CLI, and waits for the line "the core is ready". The pid of that line and of "the core starts" must be the pid that it started, and the version of the start line must be the release version. Then it closes the window of that pid (`taskkill /PID <pid>`, with no `/F`), checks that the app ends through its shutdown (the line "the core stops") and that each child process ends, uninstalls the app silently and checks that the app is gone. The test run 51682870486 of 24 December 2026 passed each step on `windows-2025`.
- **Only on the runner.** The smoke test runs only when `GITHUB_ACTIONS` or `CI` is `true`, or with `--on-this-machine`. On a machine with a real install it would break that install: the installer and the uninstaller replace and then delete the entry in "Installed apps" and the shortcuts, the next install proposes the deleted temporary folder, and the test app uses the real webview data folder.
- Each build job gives the name and the SHA-256 of its file as job outputs. The jobs `attest` and `release` download each artifact by its name into a folder of its own, and compare each file with the outputs of the job that built it: one build job cannot replace a file of another. `SHA256SUMS` holds one line for each file: the DMG, the installer and the two Linux files. The job `attest` attests the four files. The job `release` needs the three build jobs: a failed Windows build gives no draft release. Only a run from `develop`, `main` or a tag `v*` makes the draft.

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
| Graceful signal (`SIGTERM`, `SIGINT`) | None (`platform::GRACEFUL_SIGNAL` is false). `platform::signal` sends nothing for `Term` and `Int`. The stop procedure thus has no graceful step on Windows: a child ends by `TerminateProcess`. A CLI that its driver asked to end gets its time before the stop (below). |
| `SIGTERM`, `SIGINT`, `SIGHUP` to the core | The console events (Ctrl+C, Ctrl+Break, close, logoff, shutdown) through `SetConsoleCtrlHandler`. An app with no console gets none: the window system ends it through the exit events of Tauri. |

The parent pid on Windows can name a process that is gone, or a newer process with the same pid. `platform::facts` gives the parent only when it lives and is older than the child.

A job whose start time cannot be read is refused at the spawn: the child does not run. The start time is the key of each later use of the job, so a job without it would never get the group stop.

### The stop of a CLI

Each CLI ends itself at the end of its input. The stop of a session uses that on Windows, in place of the graceful signal:

- **Codex.** The driver closes stdin, waits for the exit (`stop_grace`, 1 s), then runs the stop procedure (`end_child` in `drivers/codex/server.rs`). This is the same on each system.
- **Claude Code.** The driver closes stdin and asks for the stop. On Windows, when no turn runs, the process task then waits for the exit (`stop_grace`, 3 s) before the stop procedure: `ChildControl::stop_after_end_request`. A stop while a turn runs ends the process at once: the CLI would end its turn first. On Unix the graceful signal is the request, as before. The tests `a_child_that_was_asked_to_end_ends_itself_before_the_stop` and `a_child_that_does_not_end_itself_is_stopped_after_the_wait` (`process/manager.rs`) prove the wait with a stand-in child. It is not tested with the real CLI.
- **Each other stop** (a fault, a turn on a wrong route, the stop of the app, a git run at its time limit) ends the process at once on Windows. A CLI that writes its session file at that moment is in the same case as after a crash of the CLI.

Limits:

- `stop_all` (the exit hooks, and the last step of a quit) ends at once each child that still runs then.
- A child that the core starts with no job (`platform::new_session`: the watchdog) does not die with the core. That is the purpose of the watchdog.
- A git run that passes its time limit ends by `TerminateProcess`. The read runs of the app take no lock in the repository of the user (`GIT_OPTIONAL_LOCKS=0`), so a stopped `git status` leaves no `index.lock`. A stopped write run can leave a lock file: `worktree add` (the app removes what its own add left: "Known limits", 1), `worktree remove` and `update-ref` (the app removes nothing there; git names the lock file in its next error, and the user deletes it).

## The environment and the CLI discovery

- Windows has no login shell. The login-shell probe does not run (`platform::HAS_LOGIN_SHELL`). The agents get the environment of the app, less the route variables. This is not a failed probe: `probe_failed` stays false.
- Windows ignores the case of a variable name. `build_agent_env` makes each name upper case first, so that the removal of an API-key variable finds each spelling.
- The home directory is `HOME`, else `USERPROFILE` (`AgentEnv::home`).
- A CLI with the name `claude` can be `claude.com`, `claude.exe`, `claude.bat`, `claude.cmd` or `claude` (`platform::executable_names`, in the order of the default `PATHEXT`). The fallback folders after `~/.local/bin` are `%APPDATA%\npm` and `%ProgramFiles%\nodejs`.
- **The core never starts a program through `cmd.exe`.** An argument of a CLI holds quotes, line breaks and `%` (the protocol card, JSON), and the command interpreter reads such text as commands. `platform::program_command` gives the real program of a file, or nothing:
  - A program (`.exe`, `.com`): the file itself.
  - A command script of npm (`claude.cmd`): the one `.exe` file that the script names below its own folder, or `node.exe` with the one `.js` file that it names. `node.exe` comes from the folder of the script, else from the `PATH` of the environment of the agent (the rule of the script itself).
  - A script with a `#!` line: its interpreter. `sh` and `bash` come from Git for Windows, each other interpreter from the `PATH` of the environment of the agent. The tests use this for the fake CLI scripts.
  - Any other command script: nothing. **This install form is not supported.** `platform::is_executable_file` is false for such a file, so the discovery skips it: the provider status shows "not found", or "the configured path is missing" for a path that the user set. The UI never offers a CLI that cannot start.
- The UI shows the path that the discovery found (the script), not the program behind it.

## Private files

Unix uses the modes 0600 and 0700. Windows uses a protected access control list with full access for three accounts: the user of the core, the system account and the administrators group. Nobody else has access.

- A private directory gives its list to each new file and folder in it.
- A new private file and a new private directory have the list from their creation: the system makes them with it (`CreateFileW` and `CreateDirectoryW` with security attributes). No moment exists in which another account can open the file with the list of its folder. This matters in a data directory that the user chose (`AICHATROOMS_DATA_DIR`) and that other accounts can read.
- A file that exists and is not private (an older log file, a lock file) gets the list at its next open. Until then it has the list that it had.
- The database: the core makes an empty `-wal` and an empty `-shm` file with the private list before SQLite opens the database, because SQLite makes them with the list of the folder. In a data directory that the user chose and that is not private, a `-wal` or `-shm` that SQLite removes and makes again while the app runs has the list of that folder until the next start.
- A symbolic link or a junction at the path of a private file is refused.

## Paths

- `platform::canonicalize` gives the real path in the normal form (`C:\folder`). The standard library gives the form `\\?\C:\folder`, which git and the CLIs refuse. Do not call `std::fs::canonicalize` for a path that goes to git or to a CLI.
- A path such as `/work/repo` is not absolute on Windows. The hub refuses it as the path of a repository.
- `/dev/null` is a normal path on Windows (`\dev\null` on the current drive), which a user can make. `platform::NULL_DEVICE` is the null device of the system (`\\.\NUL` on Windows). The Codex driver uses it as the `command` of a server that is off (`OFF_COMMAND`).
- **The hooks folder of the git runs** (issue #451). Each git run of the app gets `-c core.hooksPath=<path>` from `platform::no_hooks_dir`, so that git finds no hook.
  - On Unix the path is `/dev/null`: a device, which cannot hold a file.
  - On Windows the path is a new folder for each run, `<data directory>\git-hooks\run-<32 random hexadecimal digits>`. The folder `git-hooks` is private (the list of "Private files", not inherited), and the app checks that before each run (`is_own_private_dir`; else the git run fails). The system makes the folder of the run with the private list, and the call fails when the path exists, so the folder is empty. The app holds the folder open for the whole run with no delete sharing, so nobody can delete, rename or replace it while git runs. After the end or the stop of git, the app closes the handle and removes the folder. A file in it at the removal gives a warning in the log.
  - At startup the core removes each empty `run-*` folder that a crash or a kill left in `git-hooks` (`platform::sweep_hooks_dirs`: no link is followed, and no content is removed). The app does not use `%TEMP%` for these folders. (`Git::new` without the folder of the core, in the tests, uses `%TEMP%\aichatrooms-git-hooks`.)
  - `/dev/null` is not used on Windows. Git for Windows reads a path that starts with `/` below its own install folder (`<Git>\mingw64\dev\null`, checked with git 2.31.1). In an install for one user (`%LOCALAPPDATA%\Programs\Git`), a program of the user can make that folder and put a hook in it.
  - The null device (`\\.\NUL`) is not used either: git would look for `\\.\NUL\<hook>`, and no document or test says what the system answers for that path.
  - The limit: a program with all the rights of the user (no sandbox) can change each folder of the user, also this one, for example through a change of its list. Such a program can already run each command as the user, so a hook gives it no new right. A sandbox that runs with a restricted token or as another account gets no access to `git-hooks` and to the folders in it: it cannot add, delete or replace a folder there.
- Windows keeps some names for devices (`con`, `nul`, `aux`, `prn`, `com1`, `lpt1`, ..). The name of an agent is the name of its worktree folder and of its branch file, and the name rule of the hub (`[a-z0-9-]{1,24}`) permits such a name. The worktree manager refuses it with a clear text before any git run (`WorktreeError::ReservedName`, `platform::is_reserved_file_name`). An agent with no worktree can have such a name.

## Codex and the trust of a folder

For a repository that the user did not trust in the app, the Codex driver sends `untrusted` for the working directory and each folder above it (issue #370). Codex compares the keys of its `projects` table as text, and on Windows a folder has more than one spelling.

The runs of 23 December 2026 (codex-cli 0.180.0, Windows 11, `codex app-server` with a new `CODEX_HOME` for each case, no login, no turn) and the source of the tag `rust-v0.180.0` (`codex-rs/config/src/loader/mod.rs`, `project_trust.rs`) gave:

- Codex looks up the ASCII lower-case form of the real path of a folder first, then the lower-case form of the path as given. For the instruction files (`AGENTS.md`) the first key is the lower-case real path with the prefix `\\?\`.
- A key that is equal wins. With no equal key, Codex takes a key that differs only in the case of its ASCII letters.
- When Codex itself trusts a project, it writes the lower-case key.
- **The fault that this found.** The driver sent the path as given and the real path, with the letter case of the file system. A user entry in the lower-case form (the form that Codex writes) or in the upper-case form then won, and Codex loaded the project layer and `AGENTS.md` of a repository that the user did not trust in the app.
- **The fix.** The driver also sends each spelling of `platform::other_spellings`: the lower-case form, the verbatim form (`\\?\C:\..`) and the lower-case verbatim form. Each key that Codex looks up first then has an equal entry of the driver. On macOS and Linux the table is unchanged.
- A user entry with `/` between the parts, with a short name (`REPOMI~1`) or with `\` at its end never matched in the runs.

The live check `tests/live_codex_trust.rs` gives Codex a user entry in each spelling and proves that the table of the driver wins. It makes no turn and uses no login. Run it after each new Codex version on Windows:

```sh
AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_codex_trust -- --nocapture
```

### Letters that are not ASCII (issue #450)

**What Codex does now.** codex-cli 0.180.0 makes each key with `to_ascii_lowercase` of the canonical path and of the path as given (`normalized_project_trust_keys` in `codex-rs/config/src/loader/mod.rs` of the tag `rust-v0.180.0`), looks up an equal key first, and then takes the smallest key that is equal when it ignores the case of ASCII letters (`project_trust_for_lookup_key`). The review of PR #478 read this source. So for 0.180.0 the ASCII form of the driver is the key, also for a folder with other letters.

**A later Codex** can fold each letter. The driver thus sends one lower-case form for each method of a fold (`platform::lower_case_forms`), as a plain path and as a verbatim path. The count is fixed (at most six forms), whatever the length of the path:

1. ASCII (`to_ascii_lowercase`, the method of 0.180.0);
2. the full lower-case form of Unicode (`to_lowercase`, with the final `ς`);
3. the simple lower-case form of each character (`İ` gives `i`);
4. the full case folding of Unicode (`ß` gives `ss`);
5. the simple case folding of Unicode (`ß` stays `ß`, `ς` gives `σ`);
6. the lower-case form of the upper-case form (`ı` gives `i`).

So `C:\Users\Weiß` gets `c:\users\weiß` and `c:\users\weiss`, and `ß`, `ẞ`, `İ`, `ı`, `ſ`, `ς`, `µ`, the Kelvin sign, `ǅ`, the ligatures and Cherokee are covered. The unit tests compare the forms with the values of `UnicodeData.txt` and `CaseFolding.txt`.

**What stays uncertain** (`platform::uncertain_case_letter`): an upper-case letter of a block whose lower-case forms are newer than Unicode 7.0 (for example Georgian Mtavruli, Unicode 11, and the Cherokee capitals, Unicode 8: an older table has no lower-case form for them), and a code point that the tables of the app do not know (a later Codex, built with newer tables, can give it a case). A folder name that is not valid Unicode text is also uncertain. For these the driver cannot know the key:

- **A repository that is not trusted:** the start (and the resume) of a Codex member fails with `InvalidConfig` and a text that names the character. Each folder of the path counts, because the folders of the repository have the letters of the folders above them in their paths. The user trusts the repository in the app, or moves it to a folder whose path does not have the character.
- **The moderator** (no repository): the start fails only for such a character in the name of its own folder. The app names that folder with the member ID, so this does not occur. A folder above it (the profile folder, the data directory) gets the forms that the driver knows, and the lossy text for a name that is not text. The reason: such a folder is a folder of the user, not a folder of a repository. If a later Codex misses its key, the worst result is that Codex treats the folder as the trust settings of the user say. A `.codex` layer or an `AGENTS.md` that the user put in that folder of their own can load. No file of a repository loads. The driver still checks after the start that only the bus MCP server started and that the read limit applies, and fails the start if not.
- The rule assumes that Codex folds to lower case, as the runs showed for ASCII letters. A Codex that folds to upper case or with a locale (Turkish `I` to `ı`) is not covered. An existing character with no case that a later version of Unicode gives a case (as Unicode 8 did for Cherokee) is not covered either.
- `tests/live_codex_trust.rs` has a case with such a folder (`RepoÄrgerÖlÜber`). It did not run yet.

Not checked: a run of the case above with the real CLI, a path on a network share, a junction or a `subst` drive in the path, `thread/resume` (the same loader, by the source), and the later loads of the configuration in a thread.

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

A test of a mechanism that only one system has asks a platform fact and ends early on the other system. It prints a line that starts with `skipped:`. cargo reports such a test as "ok". On Windows, `pnpm test:rust` thus prints at its end the count of the places in the tests that ask for such a fact, so that a new one is visible in the log of the CI job.

The test helpers of the platform files (the facts below, `set_mode`, `mode_of`, `symlink`, `dir_link`, `set_paused`, `TermSignals` and others) exist only with the cargo feature `test-support`. Only the dev-dependency of the crate on itself turns it on, so the app has none of them.

- `set_mode` on Windows gives or takes the read access of each user, and `mode_of` shows 0644 or 0755 for a file or a folder that is not private. The tests "a wider mode becomes private" thus check the real list on Windows.
- `dir_link` makes a link to a folder in the form that each user can make: a junction on Windows. The tests of a link to a folder (the folder of the app in a repository, the `.git` entry of a worktree, the folder of a moderator, the trust scan, the log folder) use it, so they run on each machine. A test with a link to a file still ends early on a Windows that cannot make a symbolic link (no developer mode).

| Fact | Meaning |
| --- | --- |
| `platform::UNIX_PATHS` | `/work/repo` is an absolute path. |
| `platform::UNIX_PROCESSES` | Signals, sessions and process groups exist. |
| `platform::HAS_LOGIN_SHELL` | The login-shell probe and the watched launcher run. |
| `platform::posix_shell()` | The shell that runs a `#!/bin/sh` script, if one is installed. |

### The shells of Git for Windows in the tests (issue #480)

All shells and tools of Git for Windows share one memory of their runtime (`msys-2.0.dll`). The first process fills it, and it goes away with the last process. When the first process is ended while it fills the memory, each process of the runtime that starts then waits 15 s. After the wait it can end with `fatal error - add_item (...) failed, errno 1`, the exit code 0xC0000005 and no output. A loop on the CI runner (28 December 2026, git 2.56.1.windows.2; each round ends one shell in its first 260 ms and starts two more) showed this in 9 of 7367 rounds, with 18 of 14734 shells. With one more shell that stays alive, the same loop showed it in 0 of 15421 rounds.

This is the probable cause of the failures of issue #480 ("did not exit in 10000 ms", or an empty output), in tests that ran just after a test that ends a shell early. It is not proven: the logs of those failures do not have the text of the fault, and they did not come back in 101 runs of the unit tests. `scripts/test-rust.mjs` now keeps one shell alive during the whole run on Windows, so no test process is the first one. Run the tests through `pnpm test:rust`, not through cargo.

## The in-app updater

The updater of `v0.2.0` (`docs/design-updater.md`; issue #485) also runs on Windows. The update package of Windows is the NSIS installer of the release (the key `windows-x86_64-nsis` of `latest.json`). What is built:

- **The place** (`update/place.rs`, `docs/design-updater.md`, section 6). The action is `Install` only when no other account can change the program, a folder above it, or the temporary folder (`platform::others_can_change` in `process/platform/windows.rs`: no link or junction, a trusted owner, and no allowed entry of the access list that gives another account a right to change the entry). Else the dialog opens the release page (`SharedPlace`). A check that fails gives `NoWriteAccess`. A program path that is not absolute gives `UnknownPackage`. The Windows rule does not call `platform::can_write`. `platform::start_app_image` is always `Unsupported` on Windows.
- **The install** (`docs/design-updater.md`, sections 6.2 and 7.2). The core stops, then ends the watchdog and waits for its end (the watchdog is the same `.exe`, and the installer cannot replace a file that runs). The log file has no write buffer (`logging.rs`), so each line is in the file before the install. Then `tauri-plugin-updater` writes the installer in a new folder in the temporary folder, starts it with `ShellExecuteW` and the arguments `/P /UPDATE /R /ARGS`, followed by the program arguments of the app, and ends the app with `exit(0)`. The updater setting `plugins.updater.windows.installMode` is `passive` (in `tauri.conf.json` from the commit with the public key, `docs/design-updater.md`, section 3): the installer shows a progress window and needs no click. The NSIS setting `bundle.windows.nsis.installMode` stays `currentUser`.
- **The restart** (`docs/design-updater.md`, section 6.4). The installer starts the new app. When `ShellExecuteW` fails, the app starts the old version again (`request_restart`). Both processes outlive the core: the exception D9 of the owner (`AGENTS.md`, "Rules the code must keep").

The tests of the updater run on Windows in CI with a fake source and a fake update server (`tests/update_service.rs`, `tests/update_server.rs`, the table tests of `others_can_change`). The install cases of `tests/update_server.rs` run only on macOS and Linux. The update smoke test (`.github/workflows/update-smoke.yml`, issue U8) installs the NSIS installer of a debug build on a Windows runner and watches the update from 0.0.1 to 0.0.2 (`docs/design-updater.md`, section 12.3). "Not verified on Windows" below lists the open points.

## Known limits and open points

1. **A stopped `git worktree add` gets no time to clean up.** git gets no graceful signal on Windows, so it leaves its half-made worktree with the lock "initializing" and a lock file of the branch. `undo_add` (`src-tauri/src/worktree/git.rs`) removes only what the facts show as its own:
   - The worktree entry at the path of the plan. It uses `git worktree remove --force --force` only when the entry has the lock reason "initializing", which git itself sets for an add that runs. A lock of the user has another reason and stays.
   - The lock file of the branch, only when the app stopped the git run of the add at its time limit, no other worktree uses the branch, and the file is not older than the start of the add. A lock of another git stays (test `a_branch_lock_of_another_git_stays`).

   The same code runs on Unix after a kill of git. The test `an_add_over_its_limit_is_stopped_and_leaves_no_branch` proves the retry on Windows.

   Issue #452: a git before 2.31 prints no `locked` line in `git worktree list --porcelain`. With no such line, `undo_add` reads the lock file of the entry (`<common dir>/worktrees/<id>/locked`, the admin folder whose `gitdir` names the path of the plan). git writes the reason as a message of its language (`_("initializing")`), so the add run gets `LC_ALL=C`, and the reason is `initializing` in each language. A lock with another reason stays, with the entry and the branch (tests `the_undo_of_a_stopped_add_reads_the_lock_file_of_an_old_git` and `the_undo_of_an_add_keeps_a_lock_of_the_user_with_an_old_git`, with a stand-in git that prints no `locked` line). The add run gets `LC_ALL=C` in each case; the only effect is that an error of the add is in English. If git ends after the lock file and before the `gitdir` file (git makes the worktree folder between them), git does not list the admin folder, so `undo_add` finds no entry and deletes the branch when it still points at the base. The empty worktree folder and the admin folder stay (git does not prune a locked admin folder). A retry then gives `PathTaken`: the user removes the empty folder (`<repo>\.aichatrooms\worktrees\<room>\<agent>`) and the admin folder (`<repo>\.git\worktrees\<agent>`, with only the file `locked`).
2. **No graceful signal.** See "The stop of a CLI".
3. **The exit path through the console events is tested only in part.** A unit test checks the byte and the wait of each console event. No test sends a real console event to the core: the tests of `SIGTERM`, `SIGINT` and `SIGHUP` end early on Windows.
4. **The time limit of a git run (10 s) can be too short** on a Windows machine with a high load: one test run gave "git did not end in time at status".
5. **A process that the sweep cannot open counts as alive.** `platform::check_known` gives "unknown" for "access denied". A row of an old core whose pid now belongs to a process of the system thus waits until that process ends.
6. **The tests cover Codex with the real CLI on Windows only for the trust keys.** See "Codex and the trust of a folder". The run of the owner ("Status" above) used the real CLI, but it has no record.
7. **The fake CLI scripts are slow on Windows.** Each one runs as two processes (the wrapper `bin\sh.exe` of Git for Windows, then `usr\bin\sh.exe`), and each tool start in a script takes about 0.3 s under load. Some driver tests thus use longer limits on Windows, and `codex_driver` runs at most 6 fake CLIs at the same time there.
8. **The Unix code of this change is compiled only in CI.** The port was made on a Windows machine with no Unix build. The macOS and Linux jobs of CI are the check of `platform/unix.rs` and of the tests on those systems.

9. **A stop of an agent can delay the shell commands of other agents.** The app starts the real CLIs as native programs, so the fault of issue #480 ("The shells of Git for Windows in the tests") does not stop the start of an agent. But a tool command that a CLI runs in Git Bash uses that runtime. If the app stops an agent in the first moments of its Git Bash, and no other process of Git Bash runs, a tool command that another agent starts in the next 15 s can wait up to 15 s and then fail with the text above. From the mechanism, a later command works again; nobody measured it. A CLI that is a `#!/bin/sh` script (`cli.path.<provider>`) starts through the same shell: its version check can then fail, and the log says so. No run with a real CLI showed this, and the app has no measure against it.

### Not verified on Windows

The run of the owner with the real CLIs ("Status" above) has no record, so it closes none of these points. The Windows preview of the first release has none of them. A Windows release that is not a preview needs them first:

- The M0 spikes of PRD 5 (none ran on Windows).
- A live test of each driver with the real CLIs (real turns: the owner approves each run).
- The stop of a real CLI: that Claude Code and Codex end in time after the close of stdin, and that a session file is whole after a stop at once.
- The trust rule for Claude Code on Windows (`--setting-sources user` is the same flag on each system; no run checked it there).
- The points "Not checked" of "Codex and the trust of a folder".
- A real console event (Ctrl+C, close, logoff) to the core.
- An install by hand on a Windows 11 machine: the SmartScreen warning, the block by Smart App Control, the Start menu entry, an update over an older version, and the uninstall with and without "Delete the application data".
- The update from the app ("The in-app updater" above; `docs/design-updater.md`, sections 2.3, 6.2, 12.3 and 12.4): a real install by the installer that the app downloaded, the start of the new version by the installer, the restart of the old version after a failed start of the installer, SmartScreen and Smart App Control for the downloaded installer, whether the new app gets the environment of the old one when the user is not elevated, and the rule "Other accounts" on a real install by a user. The update smoke test (issue U8, `docs/design-updater.md`, section 12.3) installs on a runner of GitHub, which is elevated with UAC off: there the installer starts the new app with the token of the desktop shell and the environment of the user profile, not with the environment of the old app. The path of a user with UAC on (`ShellExecuteW`) is for the proof before the release (section 12.4, an owner step). That proof ran on macOS only (1 January 2027), and its Windows step did not run (owner decision of 1 January 2027: macOS alone is sufficient for `v0.2.0`; `docs/design-updater.md`, section 15). Run that proof from a terminal that is not elevated: from an elevated terminal the new version loses `AICHATROOMS_DATA_DIR`, opens the real data folder and changes its database, and the older version then cannot open it. If this happens, put the database copy back by the steps of `site/install.md`, "When the new version does not work".
- The life of the app while remote access is on (phone issue 2.3, `docs/design-phone.md`, section 13). The tests use a fake of each call of the OS, and no run on Windows used the real ones: the tray icon in the notification area and its menu, the hide of the window at a close and its return from the tray, the question before "Quit" while agents work, the login item (the value in the `Run` key of the user that `tauri-plugin-autostart` writes, with `--hidden`, and its read for the page, issue #624: an entry that the user disabled in Task Manager must read as off), a start at login with no window, and "Keep the computer awake" (`SetThreadExecutionState` with `ES_SYSTEM_REQUIRED` on the thread of the lock: that the computer does not sleep when idle, that the screen still sleeps, and that the lock ends with the app, also after a crash).
- The owner of the bus connection of each CLI, also with an npm install (S1 of #431; issue #567). In v0.2.0 the bus runs no peer check on Windows (`platform::PEER_CHECK_ON`, owner decision O9), so the limit of v0.1.0 stays: an agent that can read the data directory can act as another member (`docs/design-agent-identity.md`, section 12).
- The Codex sandbox and the bus identity (#431).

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
