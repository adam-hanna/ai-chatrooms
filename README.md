# AI Chatrooms

AI Chatrooms is a desktop app. You create chat rooms, put several AI coding agents in each room, and let the agents hand work to one another. The app starts and drives each agent itself, through the command-line tools (CLIs) of Claude Code and Codex. A moderator agent decides each message between agents.

**The documentation is at <https://adam-hanna.github.io/ai-chatrooms/>.**

- [Install](https://adam-hanna.github.io/ai-chatrooms/install)
- [Your first room](https://adam-hanna.github.io/ai-chatrooms/first-room)
- [Guide](https://adam-hanna.github.io/ai-chatrooms/guide/rooms-agents-messages)
- [Known limits and troubleshooting](https://adam-hanna.github.io/ai-chatrooms/reference/limits-and-troubleshooting)

The specification is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. Instructions for contributors and coding agents are in `AGENTS.md`.

## Install

Download the app from the [Releases](../../releases) page:

- **macOS 15 or later on Apple silicon:** the DMG file. The app has an ad-hoc signature, so the first start needs **Open Anyway** in System Settings, Privacy & Security.
- **Windows on x64 (preview):** the installer, with no signature. It needs Git for Windows.
- **Linux on x64 (preview):** a Debian package and an AppImage. They need git.

You also need Claude Code or Codex (or both), installed and logged in with your subscription. [Install](https://adam-hanna.github.io/ai-chatrooms/install) on the documentation site gives each step, how to check a download, and how to remove the app.

## Privacy

- The app keeps its data on your computer. It has no account and no telemetry.
- Agents run on your subscription login. The app needs no API key and stores no credential.
- The agent CLIs send your prompts and the files that the agents read to their providers, as they do in a terminal.
- An export and a debug log can hold secrets. Check them before you share them.

[Your data, logs and privacy](https://adam-hanna.github.io/ai-chatrooms/reference/data-and-privacy) gives the details.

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

The bundles are in `src-tauri/target/aarch64-apple-darwin/release/bundle/` (macOS), `src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/` (Windows) and `src-tauri/target/x86_64-unknown-linux-gnu/release/bundle/` (Linux). A release build uses the real data directory of the app ([Where the app keeps its data](https://adam-hanna.github.io/ai-chatrooms/reference/data-and-privacy#data-folder)). `pnpm release:smoke` uses a temporary data directory. With `--isolated`, the app also runs no login shell and finds no CLI, so no CLI runs. The webview of the app still uses its real WebKit and Caches folders. `AGENTS.md` gives the development commands (`pnpm dev:app`, `pnpm check`).

## Documentation site

The user documentation is in `site/`: a [VitePress](https://vitepress.dev/) site with its own `package.json` and lock file. It is not a part of the root install, and `pnpm check` does not build it. The design documents in `docs/` are for developers and are not pages of the site.

```sh
pnpm --dir site install
pnpm --dir site docs:dev      # a local preview
pnpm --dir site docs:build    # the build; a dead internal link fails it
```

The workflow `.github/workflows/pages.yml` builds the site for each pull request that changes `site/`, and deploys it to GitHub Pages from `main`. Write each new text for users in `site/`, not in this README.

## License

See `LICENSE`.
