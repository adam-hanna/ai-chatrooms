# Install

The release is on the [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases) of the repository. Each release has these files:

| System | File | State |
| --- | --- | --- |
| macOS 15 or later, Apple silicon (M1 or later) | `AI-Chatrooms_<version>_aarch64.dmg` | Release |
| Windows on x64 | `AI-Chatrooms_<version>_x64-setup.exe` | [Preview](#windows) |
| Linux on x64 (Debian, Ubuntu) | `AI-Chatrooms_<version>_amd64.deb` | [Preview](#linux) |
| Linux on x64 (other distributions) | `AI-Chatrooms_<version>_x86_64.AppImage` | [Preview](#linux) |
| The phone app: Android 7.0 or later, arm64 (from 0.2.0) | `AI-Chatrooms_<version>_android-arm64.apk` | [Preview](./guide/phone#android) |
| The phone app: iPhone, iOS 15 or later (from 0.2.0) | `AI-Chatrooms_<version>_ios-unsigned.ipa`, with no signature | [Experimental](./guide/phone#iphone) |

Each release also has `SHA256SUMS`, with the SHA-256 checksum of each file, and `AI-Chatrooms_<version>_AppImage-sources.tar`, with the source of the GPL and LGPL libraries in the AppImage ([Third-party notices](./reference/settings#third-party-notices)). You do not need this file to install the app.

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

The app has an ad-hoc signature or, from version 0.2.0, a signature of the release certificate of this repository. The notes of each release say which one. The owner of the repository made this certificate, not Apple, so macOS does not trust it. The app does not have a Developer ID signature from Apple, and Apple did not notarize it. Thus macOS does not open it with a plain double-click the first time. Do these steps one time for each new download:

1. In the Applications folder, double-click **AI Chatrooms**. macOS shows a message that it cannot verify the app ("Apple could not verify..."). Click **Done**. Do not click "Move to Trash".
2. Open **System Settings**, then **Privacy & Security**. Scroll down to **Security**. You see a line that says that "AI Chatrooms" was blocked.
3. Click **Open Anyway**, and enter your password or use Touch ID. The button stays there for about one hour after step 1. If you do not see it, do step 1 again.
4. macOS asks again. Click **Open Anyway**.

From then on, the app opens with a double-click.

If macOS says that the app "is damaged and can't be opened", the download is not complete or was changed. Delete the app, download the DMG again, and [check it](#verify).

### Folder access {#folder-access}

When the working directory of an agent is in Documents, Desktop or Downloads, in iCloud Drive or on a removable volume, macOS asks for access to this folder for AI Chatrooms. Select **Allow**. To change the answer later, open System Settings, Privacy & Security, Files & Folders.

The answer belongs to the signature of the app. An ad-hoc signature is different for each build. Thus after each update, macOS can ask again for each protected folder. The release certificate is the same for each release. After an update from one version with this signature to the next one, macOS keeps the folder answers: a test app with a folder in Documents showed this. macOS is also expected to keep the access of the app to its items in the keychain. A test with a keychain of its own showed this; it is not verified yet for the login keychain. For macOS, the first version with the certificate after a version with an ad-hoc signature has a new signature, so macOS can ask again one time. A new certificate is also a new signature.

### Update {#update-macos}

From version 0.2.0, the app updates itself: see [Updates](#updates). To update by hand, download the DMG of the new release and drag the app to Applications again. Replace the old app. The first start of a downloaded app needs the steps of [The first start](#first-start) again, and macOS can ask again for folder access.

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

From version 0.2.0, the app updates itself: see [Updates](#updates). To update by hand, download the installer of the new release and run it. It replaces the old version.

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

From version 0.2.0, the AppImage updates itself: see [Updates](#updates). The Debian package does not update itself. To update by hand, quit the app first. Then install the Debian package of the new release in the same way, or replace the AppImage file.

## Updates {#updates}

From version 0.2.0, the app tells you when a new release exists, and it can install the release for you. **Version 0.1.0 has no updater. Replace it by hand one time** with version 0.2.0 or later, as in [macOS](#install-the-app), [Windows (preview)](#windows) or [Linux (preview)](#linux). The new version opens the same data folder, so your rooms stay.

### What the app does {#update-steps}

The version numbers below are examples.

1. **The check.** The app checks 10 seconds after it starts, and then each 6 hours. A failed check shows nothing outside the settings. Settings, group "Updates", shows the time and the result of the last check, and **Check now** checks at once. [The update check](./reference/data-and-privacy#update-check) tells what a check sends.
2. **The offer.** When a newer version exists, the bottom of the sidebar shows "Version 0.3.0 is available". Click it to open the dialog with the version, the date and the notes of the release. Only a newer version is an offer: the app never goes back to an earlier version by itself. **Skip this version** removes the line from the sidebar for this version. The settings still show it.
3. **The download.** Click **Update and restart**. The agents continue to work while the app downloads, and the sidebar shows the progress. **Cancel** stops the download. The app installs only a package that has a signature of the update key of this repository, for a version newer than the installed one.
4. **The question.** After the download, the app always asks before it restarts. It never restarts with no click.
   - When no agent works, the dialog says "The update is ready. The app restarts to install it.", with **Restart now** and **Later**.
   - When agents work, the dialog names each one with its room. **Restart when they finish** waits: no new turn starts, and the app restarts when the agents finish. Messages are still stored, and messages between agents wait for the moderator until the restart. **Restart now** stops the running turns. Their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times. A change that an agent made in its worktree stays.
   - While the app waits, an agent that it holds shows "Held: the app updates". The actions that start new work of a CLI are refused with "The app is about to update. Try again after the restart.": start, resume or reopen a room, add an agent, replace the moderator, and retry, start fresh, edit, compact or restart an agent. Stop turn, the approvals and Pause still work. **Cancel** ends the wait, and the agents continue.
5. **The restart.** The window shows "Installing. The app restarts by itself." The app stops each agent as at a normal quit, installs the new version and starts it. The rooms continue by themselves, and the app asks the system to bring its window to the front one time. A line says "Updated to 0.3.0". When the install fails, the app starts the earlier version again and shows "The update to 0.3.0 failed", with the error and **Try again**.

On macOS, macOS can ask again for access to your folders after the update ([Folder access](#folder-access)). On Windows, the installer of the new version runs with no question and shows its progress, and then it starts the app (preview: not tested on Windows yet).

### Which packages update themselves {#update-packages}

| Package | Updates itself |
| --- | --- |
| macOS: the app in a folder that your account can change, for example Applications when your account is an administrator of the Mac | Yes |
| Windows: the installer for your user account (the only install mode of the installer) | Yes (preview) |
| Linux: the AppImage in a folder that your account can change | Yes (preview) |
| Linux: the Debian package | No. The dialog says "Download the new package and install it with apt." |
| macOS: the app runs from the DMG, or from the place of the download that you did not move | No. The dialog asks you to move AI Chatrooms to the Applications folder |
| The app is in a place that your account cannot change (for example Applications on a standard account of the Mac), or macOS does not let the app change itself there | No |
| Another account on the computer can change the app or a folder above it (on Windows, also the temporary folder) | No |
| The AppImage file is not at its place any more | No |
| A build that the app cannot identify, for example a development build, an MSI or an RPM | No |

"Another account can change the app" includes a folder that each account can change (for example `/Users/Shared` on macOS, or a folder below `C:\` that gives "Modify" to all users on Windows). It also includes a drive that the app does not trust to keep the owners of files: FAT, exFAT, a network drive, a macOS drive with "Ignore ownership on this volume", and on Linux each file system outside a list of local ones (also ZFS). The dialog then says that other accounts can change the app, also when only the file system is the cause. When the app cannot check who can change its place, the dialog says "The app cannot change its own files in this place."

When the app does not update itself, the dialog says why, with **Open release page**. Download the new version there and install it by hand, as for a first install.

### Turn the check off {#update-off}

Settings, group "Updates", has the switch "Check for updates". It is on by default. When it is off, the app sends no update request: no check and no download. **Check now** and **Update and restart** are then not available. The [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases) stays open to you in your browser.

### The database copy {#database-copy}

Before a new version changes the database, it makes a copy of the database at its first start. It does this also after an update by hand. The copy is in the folder `backups` of the [data folder](./reference/data-and-privacy#data-folder), with the name `before-<new version>-<time>.db`. Usually one copy exists. The app deletes a copy at the first complete start 30 days or more after the copy was made, and Delete room deletes each copy, because a copy holds the text of your rooms. Settings, group "Data", lists each copy with the version that opens it, and **Delete…** deletes the copies.

The copy needs free disk space of about the size of the database. When the copy fails, the app does not change the database and does not start. It shows, for example: "The app needs a copy of your database before it updates it, and there is not enough space. It needs about 120 MB in ~/Library/Application Support/dev.aichatrooms.app/backups. Your data did not change." Make space, then start the app again. The earlier version can still open the database.

### When the new version does not work {#update-go-back}

The app does not go back to the earlier version by itself. A version that does not start cannot update itself: install a later release by hand. To go back by hand, do these steps. They were not tested with a real release. Do not start the app before step 7.

1. Quit the app.
2. Make a duplicate of the whole data folder in another place ([Where the app keeps its data](./reference/data-and-privacy#data-folder)). The duplicate holds the text of each room: keep it in a place that only your account can read, not in a synced or shared folder. Delete it when the earlier version works.
3. Look in the folder `backups` of the data folder. It must hold a database copy, a file with a name such as `before-0.3.0-20270115T101530Z.db`. The new version deletes this copy at its first start 30 days or more after the update. When `backups` holds no such file, stop here and change nothing else: you cannot go back, and your rooms are only in the database of the new version. Delete the duplicate of step 2. Install a later release by hand when one comes.
4. In the data folder, move `ai-chatrooms.db` to another folder, together with `ai-chatrooms.db-wal` and `ai-chatrooms.db-shm` when they exist. Never leave an `ai-chatrooms.db-wal` or `ai-chatrooms.db-shm` file beside the database copy that you put in place: SQLite would apply it to the copy and damage it. The messages after the update are not in the database copy, so they are lost from the app. Keep the moved files until the earlier version works and a fixed release comes: a later version can open them, with the messages after the update.
5. Move the database copy from `backups` to the data folder, and rename it to `ai-chatrooms.db`. Move it, do not duplicate it, so that `backups` does not keep a second, older file of the same data. While you use the earlier version, the app deletes such a file only 30 days after it was made, and version 0.1.0 never deletes it.
6. Install the earlier version from the [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases):
   - **macOS:** delete **AI Chatrooms** from Applications, then drag the earlier version from its DMG. Do the steps of [The first start](#first-start) again.
   - **Windows:** uninstall the app in Settings, Apps, Installed apps. Do not select "Delete the application data". Then run the installer of the earlier version. When the installer starts the app at its end, that is the earlier version, and the steps 4 and 5 are already done.
   - **Debian package:** run `sudo apt remove ai-chatrooms`, then `sudo apt install ./AI-Chatrooms_<earlier version>_amd64.deb`.
   - **AppImage:** replace the file with the AppImage of the earlier version, and run `chmod +x` on it.
7. Start the earlier version. It can show "The update to 0.3.0 failed" with "The update was not installed.": close the line. When the app offers the new version again, click **Skip this version**.

Usually `backups` holds one database copy. When it holds more, Settings, group "Data", of the new version tells which version opens each copy. When you cannot open the settings, use the newest copy first. When the earlier version refuses it with a startup error, quit, move that copy away together with its `-wal` and `-shm` files, and use the next older copy.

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
