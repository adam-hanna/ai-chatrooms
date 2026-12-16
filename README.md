# AI Chatrooms

AI Chatrooms is a desktop app. You create chat rooms, put several AI coding agents in each room, and let the agents hand work to one another. The app starts and drives each agent itself, through the command-line tools (CLIs) of Claude Code and Codex.

The specification is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. Instructions for contributors and coding agents are in `AGENTS.md`.

## Install

Version 1 runs on macOS 15 (Sequoia) or later, on a Mac with Apple silicon (M1 or later). The release is a DMG file on the [Releases](../../releases) page of this repository.

### What you need

- macOS 15 or later on a Mac with Apple silicon.
- At least one of the two agent CLIs, installed and logged in with your subscription:
  - Claude Code (`claude`). Log in with `claude auth login`, or start `claude` and type `/login`.
  - Codex (`codex`). Log in with `codex login`, and select "Sign in with ChatGPT".

Agents run on your subscription login. The app does not need an API key, and it does not store a credential. The app removes API-key variables (for example `ANTHROPIC_API_KEY`) from the environment of each agent, so that an agent cannot use a key by accident.

The app checks each CLI and its login when it starts. If you log in to a CLI while the app runs, click **Check again** in Settings, group "Providers", or quit the app and start it again.

"Use my API key" (Settings, Providers) is off by default, for each provider. When you turn it on for a provider that has no subscription login, the agents of that provider use your API key, and each of their turns costs money on your API account, not on your subscription. Claude Code uses only `ANTHROPIC_API_KEY` from the environment of your login shell (a key that you export later needs a restart of the app). Codex uses only a key that you stored with `codex login --with-api-key`. The app never stores the key, and the timeline tells you when an agent moves to the key. On the API-key route the key is in the environment of the agent's tools: a command that the agent runs can read it. The app uses the key only while the provider has no subscription login. With the setting on, an agent moves to the key by itself when your subscription login expires while the app runs (also when the app restarts the agent), so you pay with no action at that time. To stop, turn the setting off: from then on, no new turn starts on the key (a turn that already runs ends normally). After you log in again with your subscription, the agents go back to the subscription at the next check: click "Check again" in Settings, Providers, or restart the app.

The app finds each CLI in this order: the CLI that you chose in Settings, Providers ("Choose CLI…"), then the `PATH` of your login shell, then `~/.local/bin`, `/opt/homebrew/bin` and `/usr/local/bin`. You do not have to start the app from a terminal.

### Install the app

1. Download the DMG file (`AI-Chatrooms_<version>_aarch64.dmg`) and `SHA256SUMS` of the release.
2. Optional: check the download. In Terminal, in the download folder, run `shasum -a 256 -c SHA256SUMS`. The result must be `OK`. This finds a damaged download only. It does not prove that the release is authentic: a person who can replace the DMG can also replace `SHA256SUMS`.
3. Optional: check that the release workflow of this repository built the DMG. Install the GitHub CLI (`gh`) and log in, then run:

   ```sh
   gh attestation verify AI-Chatrooms_<version>_aarch64.dmg \
     --repo adam-hanna/ai-chatrooms \
     --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml
   ```

   The command checks the signed build provenance that the workflow made for the DMG. Its output must say that the verification succeeded. A DMG that somebody changed after the build fails this check. The check proves where and from which commit the DMG was built. It does not prove anything about the code of that commit.
4. Open the DMG file. Drag **AI Chatrooms** to the **Applications** folder. Then eject the DMG.

### The first start (ad-hoc signature)

Version 1 has an ad-hoc signature. It does not have a Developer ID signature from Apple, and Apple did not notarize it. Thus macOS does not open it with a plain double-click the first time. Do these steps one time for each new download:

1. In the Applications folder, double-click **AI Chatrooms**. macOS shows a message that it cannot verify the app ("Apple could not verify..."). Click **Done**. Do not click "Move to Trash".
2. Open **System Settings**, then **Privacy & Security**. Scroll down to **Security**. You see a line that says that "AI Chatrooms" was blocked.
3. Click **Open Anyway**, and enter your password or use Touch ID. The button stays there for about one hour after step 1. If you do not see it, do step 1 again.
4. macOS asks again. Click **Open Anyway**.

From then on, the app opens with a double-click.

If macOS says that the app "is damaged and can't be opened", the download is not complete or was changed. Delete the app, download the DMG again, and check it with `SHA256SUMS` and `gh attestation verify` ("Install the app", steps 2 and 3).

### Folder access

When the working directory of an agent is in Documents, Desktop or Downloads, in iCloud Drive or on a removable volume, macOS asks for access to this folder for AI Chatrooms. Select **Allow**. To change the answer later, open System Settings, Privacy & Security, Files & Folders.

The answer belongs to the signature of the app. An ad-hoc signature is different for each build. Thus after each update, macOS can ask again for each protected folder.

### Settings of a repository

A repository can hold settings files for the CLIs, for example `.claude/settings.json` or `.codex/config.toml`, and instruction files such as `CLAUDE.md` or `AGENTS.md`. Settings files can run programs on your computer and let an agent act with no approval request, also on the presets Ask and Edit in worktree. You decide in the app, for each repository, if the agents load them. The default is not trusted.

- **Not trusted.** The CLIs load your own settings, and no settings file or instruction file of the repository. They do not list the skills of the repository; Codex then also does not list your own skills, and a `$<name>` mention of a skill in a message still loads it. The app tells each agent to read the instruction files with its file tools. The permission preset applies as before. Your own hooks and plugins still run, also a hook that names a script of the repository.
- **Trusted.** The CLIs load the settings files and the instruction files of the repository. Claude Code loads its hooks, `CLAUDE.md`, skills and output styles; the allow rules of its `.claude/settings.json` do not apply unless you also trusted the folder in Claude Code itself. Codex loads `.codex/config.toml`, its hooks and its rules, and `AGENTS.md`: a rule of the repository lets a matching command run with no approval request and outside the sandbox, also on Ask and Edit in worktree. Each agent loads the files of its own working folder at each start, so a worktree on another branch can load other files. Only the bus MCP server starts, as on each preset.
- The switch **Trust the settings of this repository** is in the New room wizard after **Check**, in **Room settings**, and in Add agent for a session in another folder. The wizard lists the settings files that it found, and saves the trust at once (it stays when you cancel the wizard). A change applies at the next start of each agent. A room on a repository that is not trusted shows "Repository settings not trusted" in its header.
- The app keeps the trust in its own database, never in the files of a CLI, and does not use the trust that you gave in a CLI. The key is the path of the repository root. If you move a repository, trust it again at the new path. If you replace a repository with another one at the same path, the new one has the old trust: turn it off first.
- Rooms of an earlier version start as not trusted. Each such room shows one notice in its timeline.

### Git in the worktrees

The app runs git in the worktrees of the agents with no hook, no `core.fsmonitor` program and no filter program of the repository.

- When the app makes a worktree, a content filter of your global git configuration (`~/.gitconfig`, or the system file) runs. `git lfs install` writes the Git LFS filter there, so with that usual setup the Git LFS files of the worktree are converted.
- A filter that the configuration of the repository defines (`.git/config`, for example git-crypt, or `git lfs install --local`) does not run, also when your global configuration defines the same filter name. The files that use it keep their stored bytes in the worktree (encrypted data, or Git LFS pointer files), and the member card says: Files that use the filter "<name>" are not converted in this worktree.
- After the worktree is made, the app runs no filter at all. For a repository with content filters, such as Git LFS, the app thus cannot tell whether the filtered files changed: the member card then shows "Changes not known", and Delete worktree asks before it deletes the changes.

### Updates

Version 1 has no automatic update. To update, download the DMG of the new release and drag the app to Applications again. Replace the old copy. The first start of the new copy needs the steps of "The first start" again, and macOS can ask again for folder access.

### Your data and the log files

The app keeps its data in `~/Library/Application Support/dev.aichatrooms.app/`: the database (rooms, messages, transcripts) and the folder `logs/`.

- The log file is `logs/aichatrooms.log`. At 10 MiB, the app starts a new file and keeps at most 5 files (`aichatrooms.log` to `aichatrooms.log.4`), thus at most about 50 MiB on disk.
- The default log level is `info`. At this level, the log holds no message bodies and no tool inputs. It holds paths, for example the path of the data directory, which holds your user name. For each CLI, it holds whether the app found it, whether it is logged in, and whether it is usable.
- **At `RUST_LOG=debug`, the log files hold private data.** They hold message bodies and tool inputs, which can hold source code, secrets that an agent read, or other private text. They can also hold the outputs of the CLIs that the app never logs at the default level: the e-mail address, the organization and the plan of your account, the content of your Claude settings files, and your Codex configuration with the arguments and variables of each MCP server (these can hold tokens). The files can grow to about 50 MiB on disk, and they stay on disk until newer lines replace them.
- To get a debug log, quit the app. Then start it from Terminal with `/usr/bin/env -i /usr/bin/open -n --env RUST_LOG=debug "/Applications/AI Chatrooms.app"`. `env -i` keeps the variables of your Terminal session away from the app, so that the app gets the same environment as from Finder, plus `RUST_LOG`. When you are done, quit the app and delete the folder `logs/`. Read a debug log before you share it, and remove each private value.

To remove the app:

1. Quit the app. Delete **AI Chatrooms** from Applications.
2. Delete its data: `~/Library/Application Support/dev.aichatrooms.app/` (the database and the logs).
3. Delete the data of its webview: `~/Library/WebKit/dev.aichatrooms.app/` and `~/Library/Caches/dev.aichatrooms.app/`.
4. The worktrees of the agents stay in each repository that a room used, in `<repository>/.aichatrooms/worktrees/`, each with a branch `aichatrooms/<room>/<member>`. Merge or keep the work that you want first. Then, in that repository, remove each worktree with `git worktree remove <path>` and its branch with `git branch -D <branch>`, and delete the folder `.aichatrooms/`. Do not delete the repository itself.

## Settings

Open **Settings** to see and change these groups. A change of a default changes no agent and no room that exists.

- **Providers.** For each CLI: its status, the path and how the app found it, the version, the login state with the login command, and the route of the next agent (subscription or API key). The app warns when it was not tested with the version of a CLI; the CLI stays usable. **Choose CLI…** opens a file panel, and the app uses the program that you choose; **Use automatic** removes your choice. A variable `AICHATROOMS_CLI_<NAME>` (for example in your shell profile) wins over your choice, and the path then shows "set by an environment variable". After you log in to a CLI in a terminal, or install or update a CLI, click **Check again**. **Use my API key when there is no subscription login** is off by default. Before it goes on, the app asks you, because each turn on the key costs money on your own API account. When you turn it off, no new turn starts on the key, and an agent that runs a turn on the key stops its key process at the end of that turn. The agent then starts again on the subscription, or shows that the login is needed. When an agent does not confirm in time, the app tells you the count and the providers whose agents did not confirm.
- **Defaults for new agents.** The permission preset, the context policies, the compaction threshold and the worktree toggle of each new agent. For each role preset (for example "implementer"), you can also set a provider, a model and an effort. When you choose that role in the agent form (New room or Add agent), the form sets each of these fields that you did not change in it, and one line under the model says what it set. A model that the provider no longer offers gives the default model of the provider, and a provider that cannot run an agent now is not set.
- **Defaults for new rooms.** The guardrails of a new room: the depth cap, the turns for each agent in one hour, the concurrent turns, the turn budget, the duplicate window and the routing timeout. The New room wizard starts with these values, and you can change them for one room.
- **Notifications.** Five toggles: an agent needs approval, an agent stops with an error, a guardrail holds a message, a room is quiet (off by default), and an agent now uses your API key. The app shows a notice only when its window is not in front, about 10 seconds after the event. A notice holds only the room name, the agent name and the kind. **Send a test notification** sends one notice. If nothing shows, turn on notifications for the app in the macOS notification settings.
- **Data.** The path and the size of the database, the log folder, and **Show in Finder** for each. **Export room** (see below).

## Export a room

Use **Export** in the actions of a room, or **Export room** in Settings, group "Data". Select Markdown or JSON. The app then opens a save panel, and you choose the file there. The app writes the file so that only your user account can read it (mode 0600). When the write fails, no partial file stays.

**The export holds the full transcripts of the agents: file contents, command output, paths and branch names. It can hold secrets, for example keys in a file that an agent read. Check it before you share it.**

An export holds the room and its settings, the members, each message, each routing decision and room event, and the transcript of each agent: each turn with its input, the text of the agent, each tool call with its input, each tool result, each error, each permission answer and each urgent message. It never holds a member token, a session ID, an environment variable, or the input of a permission request in the approvals tray (the tool call in the transcript holds the same tool input).

You can delete a room only when it is closed. The delete removes the messages, the transcripts, the approvals (also the "Always allow" rules of its agents) and the other rows of the room from the database. The app also tries to remove the scratch folder of each agent; when that fails, the folder stays and the log tells it. SQLite writes zeros over the deleted content, and the app then empties the `-wal` file of the database. This step is best effort: when a read runs at the same time, old copies stay in the `-wal` file until a later checkpoint, at the latest at the next normal quit of the app (after a crash of the app, at the next normal quit after a new start). The delete does not remove:

- the worktrees of the agents and their branches (they stay on disk; "To remove the app" above tells how to remove them),
- the files that you exported,
- backups of the data folder (for example Time Machine), and copies that the file system keeps after an overwrite,
- the log files (at `RUST_LOG=debug` they hold message bodies and tool inputs),
- the session files of the CLIs (`~/.claude`, `~/.codex`), which the app never writes.

## Build from source

You need Node 24, pnpm 12, Rust (the version in `rust-toolchain.toml`) and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for macOS. Then:

```sh
pnpm install
pnpm release:mac     # the release build: app and DMG, Apple silicon, ad-hoc signature
pnpm release:smoke --isolated      # optional: start the built app one time and stop it
```

The bundles are in `src-tauri/target/aarch64-apple-darwin/release/bundle/`. A release build uses the real data directory above. `pnpm release:smoke` uses a temporary data directory. With `--isolated`, the app also runs no login shell and finds no CLI, so no CLI runs. The webview of the app still uses the WebKit and Caches folders above. `AGENTS.md` gives the development commands (`pnpm dev:app`, `pnpm check`).

## License

See `LICENSE`.
