# AI Chatrooms

AI Chatrooms is a desktop app. You create chat rooms, put several AI coding agents in each room, and let the agents hand work to one another. The app starts and drives each agent itself, through the command-line tools (CLIs) of Claude Code and Codex.

The specification is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. Instructions for contributors and coding agents are in `AGENTS.md`.

## Install

Version 1 runs on macOS on Apple silicon (M1 or later). The release is a DMG file on the [Releases](../../releases) page of this repository.

### What you need

- A Mac with Apple silicon.
- At least one of the two agent CLIs, installed and logged in with your subscription:
  - Claude Code (`claude`). Log in with `claude auth login`, or start `claude` and type `/login`.
  - Codex (`codex`). Log in with `codex login`, and select "Sign in with ChatGPT".

Agents run on your subscription login. The app does not need an API key, and it does not store a credential. By default, the app removes API-key variables (for example `ANTHROPIC_API_KEY`) from the environment of each agent, so that an agent cannot use a key by accident. If a provider has no subscription login, you can turn on "Use my API key when there is no subscription login" for that provider in Settings, Providers. It is off by default. The app then uses the key only while the provider has no subscription login. When the login comes back, the agents use the subscription again.

The app finds each CLI in this order: the path that you choose in Settings, Providers ("Choose CLI…"), the `PATH` of your login shell, then `~/.local/bin`, `/opt/homebrew/bin` and `/usr/local/bin`. You do not have to start the app from a terminal.

### Install the app

1. Download the DMG file (`AI-Chatrooms_<version>_aarch64.dmg`) and `SHA256SUMS` of the release.
2. Optional: check the download. In Terminal, in the download folder, run `shasum -a 256 -c SHA256SUMS`. The result must be `OK`.
3. Open the DMG file. Drag **AI Chatrooms** to the **Applications** folder. Then eject the DMG.

### The first start (ad-hoc signature)

Version 1 has an ad-hoc signature. It does not have a Developer ID signature from Apple, and Apple did not notarize it. Thus macOS does not open it with a plain double-click the first time. Do these steps one time for each new download:

1. In the Applications folder, double-click **AI Chatrooms**. macOS shows a message that it cannot verify the app ("Apple could not verify..."). Click **Done**. Do not click "Move to Trash".
2. Open **System Settings**, then **Privacy & Security**. Scroll down to **Security**. You see a line that says that "AI Chatrooms" was blocked.
3. Click **Open Anyway**, and enter your password or use Touch ID. The button stays there for about one hour after step 1. If you do not see it, do step 1 again.
4. macOS asks again. Click **Open Anyway**.

From then on, the app opens with a double-click.

If macOS says that the app "is damaged and can't be opened", the download is not complete or was changed. Delete the app, download the DMG again, and check it with `SHA256SUMS`.

### Folder access

When the working directory of an agent is in Documents, Desktop or Downloads, in iCloud Drive or on a removable volume, macOS asks for access to this folder for AI Chatrooms. Select **Allow**. To change the answer later, open System Settings, Privacy & Security, Files & Folders.

The answer belongs to the signature of the app. An ad-hoc signature is different for each build. Thus after each update, macOS can ask again for each protected folder.

### Updates

Version 1 has no automatic update. To update, download the DMG of the new release and drag the app to Applications again. Replace the old copy. The first start of the new copy needs the steps of "The first start" again, and macOS can ask again for folder access.

### Your data and the log files

The app keeps its data in `~/Library/Application Support/dev.aichatrooms.app/`: the database (rooms, messages, transcripts) and the folder `logs/`.

- The log file is `logs/aichatrooms.log`. At 10 MiB, the app starts a new file and keeps at most 5 files (`aichatrooms.log` to `aichatrooms.log.4`), thus at most about 50 MiB on disk.
- The default log level is `info`. At this level, the log holds no message bodies and no tool inputs. It holds paths, for example the data directory and the path of each CLI, which hold your user name.
- **At `RUST_LOG=debug`, the log files hold message bodies and tool inputs.** These can hold source code, secrets that an agent read, or other private text, up to about 50 MiB on disk. They stay on disk until newer lines replace them. To get a debug log, quit the app and start it from Terminal with `open -n --env RUST_LOG=debug "/Applications/AI Chatrooms.app"`. When you are done, quit the app and delete the folder `logs/`. Read a debug log before you share it.

To remove the app, quit it, delete it from Applications, and delete `~/Library/Application Support/dev.aichatrooms.app/`. The git worktrees of the agents stay on disk until you remove them.

## Build from source

You need Node 24, pnpm 12, Rust (the version in `rust-toolchain.toml`) and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for macOS. Then:

```sh
pnpm install
pnpm release:mac     # the release build: app and DMG, Apple silicon, ad-hoc signature
pnpm release:smoke --isolated      # optional: start the built app one time and stop it
```

The bundles are in `src-tauri/target/aarch64-apple-darwin/release/bundle/`. A release build uses the real data directory above. `pnpm release:smoke` uses a temporary data directory, and `--isolated` keeps it from running your login shell and your CLIs. `AGENTS.md` gives the development commands (`pnpm dev:app`, `pnpm check`).

## License

See `LICENSE`.
