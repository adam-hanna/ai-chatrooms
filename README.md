# AI Chatrooms

AI Chatrooms is a desktop app. You create chat rooms, put several AI coding agents in each room, and let the agents hand work to one another. The app starts and drives each agent itself, through the command-line tools (CLIs) of Claude Code and Codex. A moderator agent decides each message between agents.

**The documentation is at <https://adam-hanna.github.io/ai-chatrooms/>.**

- [Install](https://adam-hanna.github.io/ai-chatrooms/install)
- [Your first room](https://adam-hanna.github.io/ai-chatrooms/first-room)
- [Updates](https://adam-hanna.github.io/ai-chatrooms/install#updates)
- [Guide](https://adam-hanna.github.io/ai-chatrooms/guide/rooms-agents-messages)
- [Known limits and troubleshooting](https://adam-hanna.github.io/ai-chatrooms/reference/limits-and-troubleshooting)

The specification is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. Instructions for contributors and coding agents are in `AGENTS.md`.

## Install

Download the app from the [Releases](../../releases) page:

- **macOS 15 or later on Apple silicon:** the DMG file. The app has an ad-hoc signature, so the first start needs **Open Anyway** in System Settings, Privacy & Security ([The first start](https://adam-hanna.github.io/ai-chatrooms/install#first-start)).
- **Windows on x64 (preview):** the installer, with no signature. See below.
- **Linux on x64 (preview):** a Debian package and an AppImage. See below.

From version 0.2.0, the app can update itself, but not the Debian package ([Updates](https://adam-hanna.github.io/ai-chatrooms/install#updates)). Version 0.1.0 has no updater: replace it by hand one time with version 0.2.0 or later.

You also need Claude Code or Codex (or both), installed and logged in with your subscription. [Install](https://adam-hanna.github.io/ai-chatrooms/install) on the documentation site gives each step and how to remove the app. [Check a download](https://adam-hanna.github.io/ai-chatrooms/install#verify) tells how to check a file with `SHA256SUMS` and `gh attestation verify`.

### Install on Windows (preview)

The installer has no signature, so Windows shows a warning before it runs. It needs Windows on x64 and Git for Windows. The preview has fewer tests than the macOS release. [Windows (preview)](https://adam-hanna.github.io/ai-chatrooms/install#windows) gives each step and the limits.

### Install on Linux (preview)

Use the Debian package on Debian 12 or later and Ubuntu 22.04 or later, and the AppImage on other distributions with glibc 2.35 or later, on x64. Both need git. The preview did not run with a real CLI. [Linux (preview)](https://adam-hanna.github.io/ai-chatrooms/install#linux) gives each step and the limits.

## Phone app (from version 0.2.0)

A phone app for Android and the iPhone controls the app on your computer from any network. It needs remote access on the computer, which is off by default and is a preview with no promise. The computer must be on and awake, and the app must run. **Nothing of the phone app ran on a real phone before the release.** [The phone app](https://adam-hanna.github.io/ai-chatrooms/guide/phone) and [Remote access](https://adam-hanna.github.io/ai-chatrooms/guide/remote-access) give each step and each limit.

- **Android:** install `AI-Chatrooms_<version>_android-arm64.apk` from the release, on the phone or with `adb install`.
- **iPhone (experimental):** the `.ipa` has no signature. Sign it with your Apple ID in a signing tool, for example AltStore or Sideloadly, on a Mac or a Windows computer. The tool gets your Apple ID login and the app: use a tool that you trust. With a free Apple ID a signature lasts 7 days. AltStore signs again from the phone only while its helper program runs on a computer on the same Wi-Fi, so a trip of more than 7 days ends the use of the app until you are back. iOS 16 and later need Developer Mode on the phone. At the first start, allow "Local Network": without it, a direct connection on Wi-Fi does not work, and the relay works.
- **Pair** at the computer only: Settings, **Remote access**, turn it on, **Pair a phone**. On the phone, **Pair a computer**: scan the QR code (Android), or type the text of **Show as text** (the iPhone app cannot scan yet). Select **Allow** only when the computer and the phone show the same number.
- "A paired phone can do almost all that you can do at this computer. Pair only your own phone." On Windows and Linux, a program that runs as your user, also an agent that runs a command with no sandbox, can turn on remote access and let in a device of its choice.
- **Relays.** With no own relay, the app uses the free public relays of the company behind iroh. The company says that they are for "development and hobby use only", and: "We recommend against using public relays for sensitive or confidential data." The content is encrypted from end to end, but the relay sees the IP addresses, the times and the amounts of data. With an own relay, the app still uses the public lookup service of that company: it gets the URL of your relay, and it sees the IP address of the computer and when remote access is on.
- **Notifications** come only while the phone app runs. There is no push server.
- **A lost phone:** remove it at the computer as soon as you can (Settings, **Remote access**, **Remove**), or from a second paired phone with its short key. From the phone app you cannot let a phone in, only remove one.
- **macOS after an update:** the app has an ad-hoc signature, so after an update macOS can ask for your password at the computer before the app reads the key of remote access. Until somebody answers, the phone cannot connect.

## Privacy

- The app keeps its data on your computer. It has no account and no telemetry.
- From version 0.2.0, the app asks GitHub for one public file to find a new version. The requests hold no identifier and no data of your rooms. The switch "Check for updates" in the settings turns it off.
- Remote access (from version 0.2.0, off by default) connects the computer to your paired phones, through a relay when no direct path exists. The relay and the lookup service see the IP addresses and the times, not the content.
- Agents run on your subscription login. The app needs no API key and stores no credential. The one exception, from version 0.2.0: the keys of remote access, only in the key store of your system.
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
pnpm --dir site docs:build    # the build; a dead link to a page fails it
pnpm --dir site docs:check    # after the build: a dead anchor fails it
```

The workflow `.github/workflows/pages.yml` builds the site and checks its links for each pull request that changes `site/`, `README.md` or `release.yml`, and deploys it to GitHub Pages at each push to `main`. "Run workflow" for "Pages" also deploys by hand from `main` or `develop`, and from no other branch (for example the first deploy, from `develop`). To check the anchors and the site URLs of this README and of the release notes, run `pnpm --dir site docs:check` after the build. Write each new text for users in `site/`, not in this README.

## License

See `LICENSE`. The licences of the third-party code in the app are in `THIRD-PARTY-NOTICES.txt` in each package, and in the app under Settings, Updates, **Third-party notices** ([Third-party notices](https://adam-hanna.github.io/ai-chatrooms/reference/settings#third-party-notices)). `pnpm notices` writes the file and checks each licence against `scripts/notices/allow.json`; `pnpm bundle` and the release builds run it. The AppImage also holds the copyright file of each Ubuntu package that it holds, and its notices name each of these packages with the source of its exact version (`scripts/notices/system.json`).
