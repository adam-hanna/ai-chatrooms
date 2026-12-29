# AI Chatrooms

AI Chatrooms is a desktop app. You create chat rooms, put several AI coding agents in each room, and let the agents hand work to one another. The app starts and drives each agent itself, through the command-line tools (CLIs) of Claude Code and Codex.

The specification is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. Instructions for contributors and coding agents are in `AGENTS.md`.

## Install

Version 1 runs on macOS 15 (Sequoia) or later, on a Mac with Apple silicon (M1 or later). The release is a DMG file on the [Releases](../../releases) page of this repository. The release also has previews for x64: an installer for Windows ("Install on Windows (preview)" below), and a Debian package and an AppImage for Linux ("Install on Linux (preview)" below). The other parts of this section are for macOS.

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
2. Optional: check the download. In Terminal, in the download folder, run `shasum -a 256 -c --ignore-missing SHA256SUMS`. The result for the DMG must be `OK`. (`SHA256SUMS` also names the files of the other systems, and `--ignore-missing` skips a file that you did not download.) This finds a damaged download only. It does not prove that the release is authentic: a person who can replace the DMG can also replace `SHA256SUMS`.
3. Optional: check that the release workflow of this repository built the DMG. Install the GitHub CLI (`gh`) and log in, then run:

   ```sh
   gh attestation verify AI-Chatrooms_<version>_aarch64.dmg \
     --repo adam-hanna/ai-chatrooms \
     --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml
   ```

   The command checks the signed build provenance that the workflow made for the DMG. Its output must say that the verification succeeded. A DMG that somebody changed after the build fails this check. The check proves where and from which commit the DMG was built. It does not prove anything about the code of that commit.

   The command above also accepts a build of this workflow from another branch, for example a test run. To accept only the commit of the release, add `--source-digest <commit>`, with the commit after "Built from" in the release notes. The release notes give this strict command with the commit filled in:

   ```sh
   gh attestation verify AI-Chatrooms_<version>_aarch64.dmg \
     --repo adam-hanna/ai-chatrooms \
     --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml \
     --source-digest <commit>
   ```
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

### Install on Windows (preview)

The Windows installer is a preview. The owner of this repository ran the app by hand on Windows with the real Claude Code and Codex CLIs. The automated tests on Windows use simulated CLIs, and no live test suite ran on Windows. The installer has no signature: no code signing certificate exists. `docs/windows.md`, "Not verified on Windows", lists what is not verified.

What you need:

- Windows on x64 (64-bit Intel or AMD). The tests ran on Windows 11 and Windows Server 2025.
- WebView2. Windows 11 has it. When it is missing, the installer downloads it from Microsoft and installs it. This needs a network connection.
- Git for Windows. The app uses it for the worktrees of the agents. A git of Cygwin or MSYS2 does not work.
- At least one of the two CLIs, installed as a Windows program (not in WSL), and logged in with your subscription ("What you need" above). The app finds each CLI in this order: the CLI that you chose in Settings, Providers, then the `PATH` of the app, then `%USERPROFILE%\.local\bin`, `%APPDATA%\npm` and `%ProgramFiles%\nodejs`. A program (`.exe`) and the command script of an npm install work. Another command script does not work (`docs/windows.md`, "The environment and the CLI discovery").

Windows has no login shell: the agents get the environment of the app, less the API-key variables.

To install:

1. Download the installer (`AI-Chatrooms_<version>_x64-setup.exe`) and `SHA256SUMS` of the release. Your browser can warn that the file is not commonly downloaded. Keep the file only if it comes from the Releases page of this repository.
2. Optional: check the download. In PowerShell, in the download folder, run `(Get-FileHash -Algorithm SHA256 AI-Chatrooms_<version>_x64-setup.exe).Hash.ToLower()`. The result must be the same as the line of the installer in `SHA256SUMS`. This finds a damaged download only, as on macOS.
3. Optional: check that the release workflow of this repository built the installer. Install the GitHub CLI (`gh`) and log in, then run:

   ```sh
   gh attestation verify AI-Chatrooms_<version>_x64-setup.exe \
     --repo adam-hanna/ai-chatrooms \
     --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml
   ```

   In PowerShell, write the command on one line. Its output must say that the verification succeeded. The check proves where and from which commit the installer was built, as for the DMG. To accept only the commit of the release, add `--source-digest <commit>`, as for the DMG (step 3 of "Install the app").
4. Double-click the installer. Windows SmartScreen shows "Windows protected your PC", because the installer has no signature. Click **More info**, then **Run anyway**. Do this only for an installer that you checked in step 3. When Smart App Control is on (Windows 11, Windows Security, App & browser control), Windows blocks the installer and the app because they have no signature, and shows no "Run anyway". The preview then cannot be installed on that machine.
5. The installer installs the app for your user account only, in `%LOCALAPPDATA%\AI Chatrooms\`. It needs no administrator rights. Start the app from the Start menu.

To update, download the installer of the new release and run it. It replaces the old version.

The app keeps its data in `%APPDATA%\dev.aichatrooms.app\`: the database and the folder `logs\`. The data of its webview is in `%LOCALAPPDATA%\dev.aichatrooms.app\`. The rules of "Your data and the log files" below apply. To remove the app, open Settings, Apps, Installed apps, and uninstall **AI Chatrooms**. Select "Delete the application data" to also delete these two folders. The worktrees of the agents stay in each repository (step 4 of "To remove the app" below).

### Install on Linux (preview)

The Linux packages are a preview. They were built and tested with simulated CLIs only, on a virtual screen with no graphics card. They did not run with the real Claude Code and Codex CLIs on Linux yet, and no person started them on a Linux desktop yet. `docs/design-m4.md`, section 11.5, lists what was tested and what was not.

What you need:

- Linux on x64 (64-bit Intel or AMD) with glibc 2.35 or later, for example Ubuntu 22.04 or later, Debian 12 or later, or a current Fedora, Arch Linux or openSUSE Tumbleweed.
- git, for the worktrees of the agents.
- At least one of the two CLIs, logged in with your subscription ("What you need" above). The app finds each CLI as on macOS: your choice in Settings, Providers, then the `PATH` of your login shell, then `~/.local/bin`, `/opt/homebrew/bin` and `/usr/local/bin`.

The release has two files. Use the Debian package on Debian and Ubuntu, and the AppImage on other distributions.

1. Download `AI-Chatrooms_<version>_amd64.deb` or `AI-Chatrooms_<version>_x86_64.AppImage`, and `SHA256SUMS` of the release.
2. Optional: check the download. In the download folder, run `sha256sum -c --ignore-missing SHA256SUMS`. The result for your file must be `OK`. This finds a damaged download only, as on macOS.
3. Optional: check that the release workflow of this repository built the file. Install the GitHub CLI (`gh`) and log in, then run this command with the name of your file:

   ```sh
   gh attestation verify AI-Chatrooms_<version>_amd64.deb \
     --repo adam-hanna/ai-chatrooms \
     --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml
   ```

   The check proves where and from which commit the file was built, as for the DMG. To accept only the commit of the release, add `--source-digest <commit>`, as for the DMG (step 3 of "Install the app"). The files have no other signature.
4. The Debian package: run `sudo apt install ./AI-Chatrooms_<version>_amd64.deb` (with the `./`). apt also installs WebKitGTK and GTK, and git when it is missing. Start **AI Chatrooms** from the menu of your desktop.

   The AppImage: run `chmod +x AI-Chatrooms_<version>_x86_64.AppImage`, then start the file. It uses GTK 3 and the graphics libraries of your system, and FUSE (the program `fusermount3` or `fusermount`). A usual desktop has them. On a small install, add the packages that the start names as missing, for example `libgles2` and `libgpg-error0` on Debian. With no FUSE, start it with `--appimage-extract-and-run`. It then unpacks into `/tmp/appimage_extracted_<hash>` and leaves this folder: delete it when you do not need it. Do not use this option on a computer with other users, because the name of the folder is always the same. The AppImage adds no entry to the menu of your desktop.

To update, install the Debian package of the new release in the same way, or replace the AppImage file. Quit the app first.

The app keeps its data in `~/.local/share/dev.aichatrooms.app/` (or below `$XDG_DATA_HOME`): the database and the folder `logs/`. The rules of "Your data and the log files" below apply. To remove the app, run `sudo apt remove ai-chatrooms` or delete the AppImage file, then delete that folder. The worktrees of the agents stay in each repository (step 4 of "To remove the app" below).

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
- **Defaults for new agents.** The permission preset, the context policies, the compaction threshold and the worktree toggle of each new agent. For each role preset (for example "implementer"), you can also set a provider, a model and an effort. The first row, "Moderator (each new room)", sets the provider, the model and the effort of the moderator of each new room. When you choose that role in the agent form (New room or Add agent), the form sets each of these fields that you did not change in it, and one line under the model says what it set. A model that the provider no longer offers gives the default model of the provider, and a provider that cannot run an agent now is not set.
- **Defaults for new rooms.** The guardrails of a new room: the depth cap, the turns for each agent in one hour, the concurrent turns, the turn budget, the duplicate window, the time until a waiting message asks for you, the moderator turns in one hour and the waiting messages for each agent. The New room wizard starts with these values, and you can change them for one room. Each count limit (all but the duplicate window and the time limit) has a **No limit** box: the field then shows "Unlimited", and that guardrail never stops the agents. With no limit, agents can use your subscription with no stop from that guardrail.
- **Notifications.** Five toggles: an agent needs approval, an agent stops with an error, a guardrail holds a message, a room is quiet (off by default), and an agent now uses your API key. The app shows a notice only when its window is not in front, about 10 seconds after the event. A notice holds only the room name, the agent name and the kind. **Send a test notification** sends one notice. If nothing shows, turn on notifications for the app in the macOS notification settings.
- **Data.** The path and the size of the database, the log folder, and **Show in Finder** for each. **Export room** (see below).

## Moderated rooms

Each room has one moderator. The moderator is an agent that you choose: a provider, a model, an effort and a prompt. It gets no worktree and cannot edit files. It decides each message that an agent sends to another agent:

- **Allow.** The message goes to the agents that the sender named.
- **Redirect.** The message goes to other members.
- **Refuse.** The message goes to no member.

For a redirect and a refusal, the moderator must give a reason. The app then sends a decision notice with the reason to the sender. Nobody changes the body of a message.

### What is held, and what is not

- Your own messages are never held. A message from you goes to the agents that you name. With no name, it goes to the moderator. An urgent message is never held.
- A message of an agent to the moderator only, or to you only, is not held. An `fyi` message is not held: it goes to nobody and starts no turn.
- A message of an agent to another agent is held, also a reply to a message that the moderator allowed. A message that is held shows "Waiting for the moderator." in the timeline. You read it at once.
- Only the sender, the moderator and you read a decision notice and its reason. The other agents cannot read a message that waits or that the moderator refused, also not with the bus tool `read_log`.
- Only you and the moderator can send a message to `all`.
- In a room that is not closed, you can decide a waiting message yourself: **Deliver**, **Redirect…** or **Dismiss…**. For you, the reason is optional. The sender is told in each case.
- When the moderator does not decide a message in time (the room setting "Time until a waiting message asks for you", 300 seconds by default), or in two of its turns, the message shows "Waiting for a decision" and asks for you. The moderator can still decide it.

### What the moderator can and cannot do

- It starts in an empty folder of the app. It gets no worktree, and the app never trusts that folder, so no settings file of a repository loads for it.
- It runs on the preset Ask, and the app denies each permission request of the moderator at once, with no request in the approvals tray. No "Always allow" rule of the app applies to it. So it cannot edit a file.
- A Claude Code moderator starts in its empty folder. Claude Code asks for a read outside that folder and for most read-only commands on such a path, and the app denies each request. The allow rules of your Claude settings can allow a read with no request (below).
- For a Codex moderator, the app sets a Codex permission profile that can read only its empty folder and the system files that programs need, and can write nothing. It also turns off the shell, the image viewer and the web search of the moderator. When Codex reports a weaker sandbox for the moderator (for example because a managed Codex configuration does not allow the profile, or the Codex CLI is too old), the moderator does not start, and its card shows the reason. Permission profiles are a Beta feature of Codex, and a live test does not prove this limit yet.
- The allow rules in your own Claude settings (`~/.claude/settings.json`) also apply to a Claude Code moderator. Such a rule lets it act with no request.
- The moderator reads each message between agents, so a hostile message can make it decide wrongly. The app sets a read limit of the CLI for a moderator on both providers. On Codex this limit is a Beta feature of the CLI. A live test confirmed that Codex starts the moderator with the limit and reports it, but not that it refuses a read, because the moderator tried none. The moderator is thus not a security boundary. Do not keep secrets where an agent CLI can read them.

### The cost

- Each message of an agent to another agent costs one turn of the moderator before the recipient gets it. A message that the moderator allows thus costs two turns: the moderator, then the recipient. A redirect or a refusal also starts a turn of the sender, which gets the reason. One turn of the moderator gets at most 10 waiting messages.
- Your messages to an agent cost no turn of the moderator.
- Each turn of the moderator counts in the turn budget of the room. The room head shows "Moderator turns".
- Use a fast model with a low effort for the moderator. The wizard suggests the fast model of each provider with the effort `low`, when the model list of the CLI has that model and you did not set a default for the moderator in Settings.
- Two room settings limit the moderator: "Moderator turns in one hour" (120 by default) and "Waiting messages for each agent" (5 by default). At the first limit, the moderator waits, and the time limit sends the waiting messages to you. At the second limit, the agent cannot send one more message to another agent until one of its messages is decided.

### The New room wizard and the members panel

- The wizard starts with the moderator row ("2. Moderator") and no agents. The moderator row is always there. Click **Edit** in the row to change the name, the provider, the model, the effort, the description or the prompt. Add each agent with **Add agent**. When the core refuses the room, the reason shows next to **Start**.
- Each agent, also the moderator, has an optional description: the field **About this agent**, at most 300 characters. Write in it what the agent does, for the other agents. Each agent gets the name, the role and the description of each other agent and of the moderator. An agent gets the full prompts of the others only when it asks for them (the `members` tool). The moderator gets the full prompt of each agent. The prompts of one room have a limit of 64 KiB together.
- In a room, the moderator card is the first card of the members panel. **Edit** changes its model, its effort, its description and its prompt. **Replace** starts a new moderator, also on another provider: its session and its context end, and the messages that wait stay for the new moderator. The app never removes the moderator of a room.

### Rooms of an earlier version

- Each room with an agent shows one notice in its timeline: from this version, the moderator decides each message between agents. The messages before the notice were delivered with no gate decision.
- A room with no moderator holds each message of an agent to another agent for you. A banner says so, with the button **Add moderator**. Until you add one, deliver, redirect or dismiss each waiting message yourself.
- A room with a moderator of an earlier version: at the first start of the room on this version (for a closed room, at **Reopen**), the app replaces that moderator. The new moderator has the same provider, model, effort and prompt, a new session, and the limits of a moderator above. If the earlier moderator had a worktree, the worktree and its branch stay in the repository. The app does not use them and does not delete them. The member card shows their path. The messages that waited for the earlier moderator go to the new one.
- A message of yours that waited for a moderator of an earlier version becomes a normal message. It is not held.

### Known limits

- While the moderator cannot run, no message between agents arrives. The line of each waiting message in the timeline says why, for example "Waiting for the moderator: it is starting.". When the moderator has an error, is held or is stopped, the room view also shows a banner with the count of waiting messages (not for a pause that you started: the room head shows the pause). You can deliver each waiting message yourself.
- Each hop between two agents waits for one turn of the moderator. A room is thus slower and uses more turns of your subscription than a room of an earlier version.
- Three kinds of message are not held, and each agent can read them with `read_log`: an `fyi` message, a message to you only and a message to the moderator only. An agent can thus pass a text to another agent that reads the log later. Such a message starts no turn of another agent.
- The bus identity of an agent is not private from the other agents of your user account. An agent that can read files outside its own folder can act on the bus as another agent, also as the moderator, and can then decide its own messages (issue #361).
- The turn of the moderator holds the first 4 KiB of each waiting message.
- The suggested moderator model of a provider applies only when the CLI lists that exact model. Else the wizard uses the default model of the CLI.
- A replace keeps no record of the earlier model and prompt of the moderator. The members panel and the export show only its settings of now.

## Export a room

Use **Export** in the actions of a room, or **Export room** in Settings, group "Data". Select Markdown or JSON. The app then opens a save panel, and you choose the file there. The app writes the file so that only your user account can read it (mode 0600). When the write fails, no partial file stays.

**The export holds the full transcripts of the agents and the prompt of each agent: file contents, command output, paths and branch names. It also holds each message and the reason of each gate decision, also those that other agents could not read: a message that waits or that was refused, and a decision notice. It can hold secrets, for example keys in a file that an agent read. Check it before you share it.**

An export holds the room and its settings, the members with the prompt of each agent, each message with its routing state, each decision and room event, and the transcript of each agent: each turn with its input, the text of the agent, the summary of its thinking, each tool call with its input, each tool result, each error, each permission answer and each urgent message. Each gate decision shows next to its message, with the moderator or you as the decider, the action, the members that got the message, the reason and the number of the decision notice. So you can follow a refused or redirected message in the file with no app. The file format has version 2. A room of an earlier version exports with its rows as they are stored. It never holds a member token, a session ID, an environment variable, or the input of a permission request in the approvals tray (the tool call in the transcript holds the same tool input).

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

On Windows, with the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for Windows and Git for Windows (`docs/windows.md`, "What you need"):

```sh
pnpm install
pnpm release:windows     # the release build: the NSIS installer, x64, no signature
pnpm release:smoke:windows --version <version> <path of the installer>   # the release runner only: install, start, stop and uninstall
```

`pnpm release:smoke:windows` installs the app in a temporary folder, starts it one time with a temporary data directory and no CLI, stops it, and uninstalls it. It is for the release runner, and runs only in CI or with `--on-this-machine`. Do not run it on a machine where you use the app: the installer and the uninstaller replace the entry in "Installed apps" and the Start menu and desktop shortcuts, and then delete them, so a real install loses them. The next install then proposes the deleted temporary folder. The test app also uses the real webview data folder `%LOCALAPPDATA%\dev.aichatrooms.app\`.

On Linux on x64, with the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for Linux:

```sh
pnpm install
pnpm release:linux     # the release build: the Debian package and the AppImage, no signature
pnpm release:smoke:linux --version <version> --out <folder for the screenshot> <path of the .deb or the .AppImage>   # the release runner only
```

`pnpm release:linux` downloads the tools that make the AppImage, checks their SHA-256 and puts them in the tool cache of Tauri (`~/.cache/tauri`). The packages need at least the glibc of the machine that builds them. `pnpm release:smoke:linux` starts the app two times with a temporary data directory and no CLI. For a `.deb`, it needs root, and it installs and removes the package. It runs only in CI or with `--on-this-machine`: do not run it on a machine where you use the app.

The bundles are in `src-tauri/target/aarch64-apple-darwin/release/bundle/` (macOS), `src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/` (Windows) and `src-tauri/target/x86_64-unknown-linux-gnu/release/bundle/` (Linux). A release build uses the real data directory above. `pnpm release:smoke` uses a temporary data directory. With `--isolated`, the app also runs no login shell and finds no CLI, so no CLI runs. The webview of the app still uses the WebKit and Caches folders above. `AGENTS.md` gives the development commands (`pnpm dev:app`, `pnpm check`).

## License

See `LICENSE`.
