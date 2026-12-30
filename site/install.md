# Install

The release is on the [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases) of the repository. Each release has these files:

| System | File | State |
| --- | --- | --- |
| macOS 15 or later, Apple silicon (M1 or later) | `AI-Chatrooms_<version>_aarch64.dmg` | Release |
| Windows on x64 | `AI-Chatrooms_<version>_x64-setup.exe` | [Preview](#windows) |
| Linux on x64 (Debian, Ubuntu) | `AI-Chatrooms_<version>_amd64.deb` | [Preview](#linux) |
| Linux on x64 (other distributions) | `AI-Chatrooms_<version>_x86_64.AppImage` | [Preview](#linux) |

Each release also has `SHA256SUMS`, with the SHA-256 checksum of each file.

## What you need {#what-you-need}

At least one of the two agent CLIs, installed and logged in with your subscription:

- **Claude Code** (`claude`). Log in with `claude auth login`, or start `claude` and type `/login`.
- **Codex** (`codex`). Log in with `codex login`, and select "Sign in with ChatGPT".

Agents run on your subscription login. The app does not need an API key, and it does not store a credential. The app removes API-key variables (for example `ANTHROPIC_API_KEY`) from the environment of each agent, so that an agent cannot use a key by accident. You can let an agent use your API key when the provider has no subscription login: see [Use my API key](./reference/settings#api-key).

The app checks each CLI and its login when it starts. If you log in to a CLI while the app runs, click **Check again** in Settings, group "Providers", or quit the app and start it again.

On macOS and Linux, the app finds each CLI in this order:

1. The CLI that you chose in Settings, Providers (**Choose CLI…**).
2. The `PATH` of your login shell.
3. `~/.local/bin`, `/opt/homebrew/bin` and `/usr/local/bin`.

You do not have to start the app from a terminal. Windows has [its own order](#windows).

## macOS {#macos}

### Install the app {#install-the-app}

1. Download the DMG file (`AI-Chatrooms_<version>_aarch64.dmg`) and `SHA256SUMS` of the release.
2. Optional: check the download ([Check a download](#verify)).
3. Open the DMG file. Drag **AI Chatrooms** to the **Applications** folder. Then eject the DMG.

### The first start {#first-start}

The app has an ad-hoc signature. It does not have a Developer ID signature from Apple, and Apple did not notarize it. Thus macOS does not open it with a plain double-click the first time. Do these steps one time for each new download:

1. In the Applications folder, double-click **AI Chatrooms**. macOS shows a message that it cannot verify the app ("Apple could not verify..."). Click **Done**. Do not click "Move to Trash".
2. Open **System Settings**, then **Privacy & Security**. Scroll down to **Security**. You see a line that says that "AI Chatrooms" was blocked.
3. Click **Open Anyway**, and enter your password or use Touch ID. The button stays there for about one hour after step 1. If you do not see it, do step 1 again.
4. macOS asks again. Click **Open Anyway**.

From then on, the app opens with a double-click.

If macOS says that the app "is damaged and can't be opened", the download is not complete or was changed. Delete the app, download the DMG again, and [check it](#verify).

### Folder access {#folder-access}

When the working directory of an agent is in Documents, Desktop or Downloads, in iCloud Drive or on a removable volume, macOS asks for access to this folder for AI Chatrooms. Select **Allow**. To change the answer later, open System Settings, Privacy & Security, Files & Folders.

The answer belongs to the signature of the app. An ad-hoc signature is different for each build. Thus after each update, macOS can ask again for each protected folder.

### Update {#update-macos}

The app has no automatic update. To update, download the DMG of the new release and drag the app to Applications again. Replace the old copy. The first start of the new copy needs the steps of [The first start](#first-start) again, and macOS can ask again for folder access.

## Windows (preview) {#windows}

The Windows installer is a preview. The owner of the repository ran the app by hand on Windows with the real Claude Code and Codex CLIs. The automated tests on Windows use simulated CLIs, and no live test suite ran on Windows. The installer has no signature: no code signing certificate exists. [Not verified on Windows](https://github.com/adam-hanna/ai-chatrooms/blob/main/docs/windows.md#not-verified-on-windows) lists what is not verified.

What you need:

- Windows on x64 (64-bit Intel or AMD). The tests ran on Windows 11 and Windows Server 2025.
- WebView2. Windows 11 has it. When it is missing, the installer downloads it from Microsoft and installs it. This needs a network connection.
- Git for Windows. The app uses it for the worktrees of the agents. A git of Cygwin or MSYS2 does not work.
- At least one of the two CLIs, installed as a Windows program (not in WSL), and logged in with your subscription ([What you need](#what-you-need)).

The app finds each CLI in this order: the CLI that you chose in Settings, Providers, then the `PATH` of the app, then `%USERPROFILE%\.local\bin`, `%APPDATA%\npm` and `%ProgramFiles%\nodejs`. A program (`.exe`) and the command script of an npm install work. Another command script does not work.

Windows has no login shell: the agents get the environment of the app, less the API-key variables.

To install:

1. Download the installer (`AI-Chatrooms_<version>_x64-setup.exe`) and `SHA256SUMS` of the release. Your browser can warn that the file is not commonly downloaded. Keep the file only if it comes from the Releases page of the repository.
2. Optional: check the download ([Check a download](#verify)).
3. Double-click the installer. Windows SmartScreen shows "Windows protected your PC", because the installer has no signature. Click **More info**, then **Run anyway**. Do this only for an installer that you checked with `gh attestation verify`. When Smart App Control is on (Windows 11, Windows Security, App & browser control), Windows blocks the installer and the app because they have no signature, and shows no "Run anyway". The preview then cannot be installed on that machine.
4. The installer installs the app for your user account only, in `%LOCALAPPDATA%\AI Chatrooms\`. It needs no administrator rights. Start the app from the Start menu.

To update, download the installer of the new release and run it. It replaces the old version.

## Linux (preview) {#linux}

The Linux packages are a preview. They were built and tested with simulated CLIs only, on a virtual screen with no graphics card. They did not run with the real Claude Code and Codex CLIs on Linux yet, and no person started them on a Linux desktop yet. [Section 11.5 of the M4 design](https://github.com/adam-hanna/ai-chatrooms/blob/main/docs/design-m4.md#115-the-linux-packages-preview-owner-decision-of-28-december-2026) lists what was tested and what was not.

What you need:

- Linux on x64 (64-bit Intel or AMD) with glibc 2.35 or later, for example Ubuntu 22.04 or later, Debian 12 or later, or a current Fedora, Arch Linux or openSUSE Tumbleweed.
- git, for the worktrees of the agents.
- At least one of the two CLIs, logged in with your subscription ([What you need](#what-you-need)). The app finds each CLI as on macOS.

The release has two files. Use the Debian package on Debian and Ubuntu, and the AppImage on other distributions.

1. Download `AI-Chatrooms_<version>_amd64.deb` or `AI-Chatrooms_<version>_x86_64.AppImage`, and `SHA256SUMS` of the release.
2. Optional: check the download ([Check a download](#verify)).
3. Install and start the app.
   - **The Debian package:** run `sudo apt install ./AI-Chatrooms_<version>_amd64.deb` (with the `./`). apt also installs WebKitGTK and GTK, and git when it is missing. Start **AI Chatrooms** from the menu of your desktop.
   - **The AppImage:** run `chmod +x AI-Chatrooms_<version>_x86_64.AppImage`, then start the file. It uses GTK 3 and the graphics libraries of your system, and FUSE (the program `fusermount3` or `fusermount`). A usual desktop has them. On a small install, add the packages that the start names as missing, for example `libgles2` and `libgpg-error0` on Debian. With no FUSE, start it with `--appimage-extract-and-run`. It then unpacks into `/tmp/appimage_extracted_<hash>` and leaves this folder: delete it when you do not need it. Do not use this option on a computer with other users, because the name of the folder is always the same. The AppImage adds no entry to the menu of your desktop.

To update, install the Debian package of the new release in the same way, or replace the AppImage file. Quit the app first.

## Check a download {#verify}

Both checks are optional.

**The checksum.** In the download folder, run the command of your system:

| System | Command |
| --- | --- |
| macOS | `shasum -a 256 -c --ignore-missing SHA256SUMS` |
| Linux | `sha256sum -c --ignore-missing SHA256SUMS` |
| Windows (PowerShell) | `(Get-FileHash -Algorithm SHA256 AI-Chatrooms_<version>_x64-setup.exe).Hash.ToLower()` |

On macOS and Linux, the result for your file must be `OK`. `--ignore-missing` skips the files of the other systems. On Windows, the result must be the same as the line of the installer in `SHA256SUMS`. This check finds a damaged download only. It does not prove that the release is authentic: a person who can replace a file can also replace `SHA256SUMS`.

**The build provenance.** This check proves that the release workflow of the repository built the file. Install the GitHub CLI (`gh`) and log in, then run this command with the name of your file:

```sh
gh attestation verify AI-Chatrooms_<version>_aarch64.dmg \
  --repo adam-hanna/ai-chatrooms \
  --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml
```

In PowerShell, write the command on one line. Its output must say that the verification succeeded. A file that somebody changed after the build fails this check. The check proves where and from which commit the file was built. It does not prove anything about the code of that commit. The files have no other signature.

The command above also accepts a build of this workflow from another branch, for example a test run. To accept only the commit of the release, add `--source-digest <commit>`, with the commit after "Built from" in the release notes. The release notes give this strict command with the commit filled in:

```sh
gh attestation verify AI-Chatrooms_<version>_aarch64.dmg \
  --repo adam-hanna/ai-chatrooms \
  --signer-workflow adam-hanna/ai-chatrooms/.github/workflows/release.yml \
  --source-digest <commit>
```

## Remove the app {#remove}

1. Quit the app, then remove it:
   - **macOS:** delete **AI Chatrooms** from Applications. Then delete its data folder and the data of its webview: `~/Library/WebKit/dev.aichatrooms.app/` and `~/Library/Caches/dev.aichatrooms.app/`.
   - **Windows:** open Settings, Apps, Installed apps, and uninstall **AI Chatrooms**. Select "Delete the application data" to also delete its data folder and the data of its webview (`%LOCALAPPDATA%\dev.aichatrooms.app\`).
   - **Linux:** run `sudo apt remove ai-chatrooms`, or delete the AppImage file. Then delete its data folder.

   [Where the app keeps its data](./reference/data-and-privacy#data-folder) gives the data folder of each system.
2. The worktrees of the agents stay in each repository that a room used, in `<repository>/.aichatrooms/worktrees/`, each with a branch `aichatrooms/<slug>/<member>` ([Worktrees](./guide/rooms-agents-messages#worktrees)). Merge or keep the work that you want first. Then, in that repository, remove each worktree with `git worktree remove <path>` and its branch with `git branch -D <branch>`, and delete the folder `.aichatrooms/`. Do not delete the repository itself.
