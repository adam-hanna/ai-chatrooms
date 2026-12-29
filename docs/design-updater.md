# Design: the in-app updater (issue #485)

The app tells the user when a new release exists. One button downloads it, installs it and starts the app again. The owner chose this on 28 December 2026 (option (B) of `docs/design-m4.md`, section 11.4) for the release `v0.2.0`.

Status: a proposal. Nothing of sections 3 to 13 is built. Section 15 has the decisions that wait for the owner. Section 16 has the issues. The code blocks are the contract between these issues: change one only together with this document.

`vibe-code` (`app/src-tauri/src/update.rs`, commit `1cf7236`) is the starting point. Section 14 lists what is different here.

## 1. Summary

- `tauri-plugin-updater` does the check, the download, the signature check and the install. Only the core calls it. The webview gets no permission of it.
- The app sends one request at launch and one each 6 hours. A switch stops all of them.
- The download runs while the agents work. The question comes after the download, and only when an agent works.
- From the answer to the restart, no new turn starts. Messages are still stored.
- The new version makes a copy of the database before it changes the database.
- macOS, Windows and the AppImage update themselves. The `.deb` opens the release page.
- The signing key is in one job of the release workflow. That job runs no code of the repository or of its dependencies.

## 2. The macOS spike (29 December 2026)

**Result: an app with an ad-hoc signature can update itself on macOS, start again, and start later with no block.** Two points need a person: the folder permissions, and an app in `/Applications` (section 2.3).

### 2.1 The set-up

The code is in `spikes/updater/`. It is an app with its own name (`Updater Spike 485`) and its own identifier (`dev.aichatrooms.spike-updater`), with no window. It uses `tauri` 2.13.0, the Tauri CLI 2.13.0 and `tauri-plugin-updater` 2.14.1. Both versions (0.0.1 and 0.0.2) have an ad-hoc signature and the hardened runtime, as our release has. The update comes from a server on `127.0.0.1`. The key is a throwaway key.

The build step had no signing key. A later step made the archive with `tar` and signed it with `tauri signer sign --app-version`. So the spike also proves the split of the release workflow (section 10).

The host: macOS 27.2.1, Apple silicon, APFS, System Integrity Protection on, Gatekeeper on. The app was in a folder of the user, not in `/Applications`.

### 2.2 The results

| Case | Update installs | App starts again | Later start with `open` | Evidence |
| --- | --- | --- | --- | --- |
| No quarantine attribute | Yes | Yes, 0.3 s after the install | Yes | The version of the bundle goes from 0.0.1 to 0.0.2, `codesign --verify --deep --strict` passes, and the log has a `start` line of 0.0.2 with a new pid and the parent 1 |
| Quarantine attribute, approved, moved by the user (`01c3`) | Yes | Yes | Yes | As above. **The new bundle has no quarantine attribute**, so Gatekeeper does not ask again |
| Quarantine attribute, approved, not moved (`00c3`): macOS starts it from a translocated place | No | Not needed: 0.0.1 runs on | - | The path has `/AppTranslocation/`. `Read-only file system (os error 30)` before any change |
| Started from a mounted read-only DMG | No | Not needed | - | The same error 30 before any change |
| One changed bit in the archive | No | Not needed | - | "The signature verification failed" |
| A signature of another key | No | Not needed | - | "The signature was created with a different key than the one provided" |
| A signature with no version | No | Not needed | - | Refused by `requireSignedVersion` |
| The old archive with its true signature, announced as 0.0.9 | No | Not needed | - | "The update was signed for version 0.0.1 but the update endpoint announced version 0.0.9" |

More facts from the runs:

- `spctl --assess` says "rejected" for each version, before and after. This is normal for an ad-hoc signature. macOS applies it only to an app with a quarantine attribute.
- Tauri 2.13 starts the app again with `/usr/bin/open -n -g` (`tauri/src/process.rs`). The new process belongs to launchd and is its own responsible process. It got the environment of the old process, so `AICHATROOMS_DATA_DIR` stays. The new window opens behind other windows (`-g`).
- The new process starts while the old one is still in its exit handler (section 7.3).
- `access(W_OK)` on the bundle and on its folder is false in both read-only places. So the app can know this before a download.
- The designated requirement of an ad-hoc signature is the hash of the code (`cdhash H"…"`), and it is different in 0.0.1 and 0.0.2. macOS ties a folder permission to this requirement. So we expect that macOS asks again after each update. No run has shown it.

The quarantine values were written with `xattr`. They have the bits that macOS sets after a person clicks "Open Anyway". No browser download and no click on "Open Anyway" was in the runs.

### 2.3 Not tested

| Point | Why | What we do |
| --- | --- | --- |
| The folder permission dialogs (Documents, Desktop, Downloads) before and after an update | Only a person can see and answer them | Owner step S1 |
| An app in `/Applications` | The limits of the spike forbid it | Owner step S1 |
| "App Management" of macOS 13 and later: macOS can refuse a change of an app by a program with another Team ID. An ad-hoc signature has no Team ID. An Apple document that covers this case was not found | As above | Owner step S1. The log line `preflight` shows it: `trialSwap` is then `PermissionDenied` |
| A true browser download, the first Gatekeeper dialog and "Open Anyway" | Only a person can answer them | Owner step S1 |
| The notification permission after an update | Only a person can see it | The proof before the release (section 12.4) |
| macOS 15 and 26, and an app that another account of the Mac installed | One host only | macOS 15: the update smoke test on the runner (section 12.3) |

### 2.4 Owner step S1 (about 10 minutes, no turn)

Do this before issue U3 starts. `<worktree>` is the absolute path of a worktree with `spikes/updater/`.

1. In Terminal: `pnpm --dir <worktree> install`, then `node <worktree>/spikes/updater/run.mjs build` (about 1 minute).
2. `mkdir ~/Documents/updater-spike-test`
3. `node <worktree>/spikes/updater/run.mjs manual ~/Documents/updater-spike-test`. Leave the window open.
4. In Safari, open `http://127.0.0.1:48485/spike.dmg`. Open the downloaded file. Drag **Updater Spike 485** to **Applications** in Finder.
5. In Applications, double-click **Updater Spike 485**. macOS blocks it. Open **System Settings**, **Privacy & Security**, and click **Open Anyway**.
6. The app has no window. macOS asks for access to Documents. Write down the text. Click **Allow**.
7. The app now updates itself and starts again. Watch for 20 seconds. Write down the text of each other dialog: a second question for Documents, a message about "modifying apps", or a request for a password. Click **Allow** for Documents. **Do not type a password: click Cancel.**
8. Double-click the app one more time. Write down if macOS blocks it.
9. Send the text of the dialogs and the file `<worktree>/spikes/updater/run/manual.jsonl`. It holds your home folder path: the agent removes it before it publishes a line.
10. Clean up: press Control-C in Terminal. Delete the app from Applications, the DMG, and the folder `~/Documents/updater-spike-test`. Then run `tccutil reset SystemPolicyDocumentsFolder dev.aichatrooms.spike-updater`.

| Result | Meaning |
| --- | --- |
| The log has `installed`, then `start` with version `0.0.2`, and step 8 opens the app | The macOS path is proven. Build section 6.1 as written |
| `trialSwap` is `PermissionDenied` | macOS refuses the update in `/Applications`. macOS then gets `OpenPage`, as the `.deb` does, until the app has a Developer ID |
| macOS asks a second time for Documents | As expected. The UI says it before the update (section 9.2) |

## 3. Versions and configuration

| Part | Version | Checked on 29 December 2026 |
| --- | --- | --- |
| `tauri-plugin-updater` | `~2.14.1` | The newest stable version. It needs `tauri ^2.12` and `tauri-plugin ^2.7.1`; we have 2.13.0 and 2.8.1. The 3.0 versions are alpha: do not use them |
| `tauri`, `@tauri-apps/cli` | 2.13.0, no change | 2.13.1 exists. An update is a separate PR |
| Rust | 1.100.1, no change | The page of the plugin names 1.94, its crate 1.90 |

Do not go below 2.14.0. Version 2.13.2 made the macOS install safe (one atomic swap, and the old app comes back after a failure). Version 2.14.0 checks the signature again in `install`.

`src-tauri/tauri.conf.json`:

```json
"plugins": {
  "updater": {
    "pubkey": "<the public key of the owner>",
    "endpoints": ["https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json"],
    "requireSignedVersion": true
  }
}
```

- `requireSignedVersion` stops an old release that is announced as a new one. We can set it from the first release, because no older signature exists.
- Do not set `allowDowngrades` or a `dangerous…` key. A test checks this.
- Do not set `bundle.createUpdaterArtifacts`. With it, `tauri build` needs the signing key in the build job.
- `releases/latest` never gives a draft or a pre-release.

**The test endpoint.** `AICHATROOMS_UPDATE_ENDPOINT` replaces the endpoint. A release build accepts only `https`. A debug build also accepts `http` on a loopback address. A value that is not valid is ignored, with a warning. The log names the host and the path at each start with the variable. The signature check stays, so the variable can lead only to a package that the owner signed.

A debug build with no `AICHATROOMS_UPDATE_ENDPOINT` never checks.

## 4. The core module

```
src-tauri/src/
  update/
    mod.rs       UpdateService: the state machine and the schedule. No Tauri type.
    place.rs     The package type, the place of the app, and the action (pure rules).
    source.rs    UpdateSource, and its implementation with the plugin. The only file that names the plugin.
    record.rs    update.json: what the last install did.
  store/copy.rs  The database copy (section 8).
  commands/update.rs
```

```rust
/// The plugin behind a trait, so that the tests need no network and no install.
#[async_trait]
pub trait UpdateSource: Send + Sync {
    /// `None`: no newer version. At most 30 s.
    async fn check(&self) -> Result<Option<Release>, UpdateError>;
    /// Downloads and checks the signature. At most 30 minutes and 500 MB.
    async fn download(&self, release: &Release, progress: ProgressFn) -> Result<Package, UpdateError>;
    /// Replaces the app. It blocks. On Windows it does not return after a success.
    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError>;
}

/// Stops the core and starts the app again. The app gives the real one.
#[async_trait]
pub trait AppLife: Send + Sync {
    async fn stop_core(&self);
    fn restart(&self);
}
```

`UpdateService` is Tauri state of its own, next to `CoreState`: it must work after the core stopped. It starts after `core://ready`. When the start of the core failed, it does not start. (An app that cannot open its database can then not offer an update. The README names the release page for this case.)

### 4.1 The types of the UI boundary

```rust
pub struct UpdateStatus {
    pub current_version: String,
    pub auto_check: bool,
    /// The time and the result of the last check of this run of the app.
    pub last_check: Option<UpdateCheck>,       // { at: UnixMillis, ok: bool }
    pub offer: Option<UpdateOffer>,
    pub phase: UpdatePhase,
    /// The error of the last download or install that the user started.
    pub error: Option<String>,
    /// What the last install did, from update.json (section 7.4). Shown until the user closes it.
    pub last_install: Option<InstallResult>,   // Updated { from, to } | Failed { from, to, text }
}

pub struct UpdateOffer {
    pub version: String,
    pub date: Option<String>,                  // RFC 3339, from latest.json
    pub notes: Option<String>,                 // plain text, at most 600 characters
    pub action: UpdateAction,
    pub skipped: bool,
}

pub enum UpdateAction { Install, OpenPage { reason: OpenPageReason } }

pub enum OpenPageReason {
    DebPackage,        // a .deb updates by download
    ReadOnlyPlace,     // a DMG or a translocated app: move it to Applications
    NoWriteAccess,     // the user cannot write the app or its folder
    AppImageMissing,   // the file of $APPIMAGE is not there
    UnknownPackage,    // a build that the app cannot identify
}

pub enum UpdatePhase {
    Idle,
    Checking,
    Downloading { done: u64, total: Option<u64> },
    Confirm { working: Vec<WorkingMember> },   // downloaded; the user must answer
    Waiting { working: Vec<WorkingMember> },   // the hold is on; the turns end
    Installing,                                // the core stops; no way back
    Broken { text: String },                   // the app could not be put back (section 7.2)
}

pub struct WorkingMember { pub room: String, pub member: String, pub state: MemberState }
```

### 4.2 Commands and events

| Command | What it does |
| --- | --- |
| `get_update_status() -> UpdateStatus` | Reads the state. Does not wait for the core |
| `check_for_update()` | A check now. Refused with `unavailable` when the switch is off |
| `start_update()` | Starts the download of the offer. Refused when the action is `OpenPage` or another step runs |
| `confirm_update(when: "now" \| "when_idle")` | Only in `Confirm` or `Waiting` |
| `cancel_update()` | In `Downloading`, `Confirm` and `Waiting`: back to `Idle`. The offer stays |
| `skip_update(version)` | Hides the notice for this version |
| `dismiss_update_result()` | Removes `last_install` and `error` |
| `open_release_page()` | Opens a constant URL with the opener plugin. No URL comes from the UI or from `latest.json` |
| `set_update_settings(auto_check: bool)` | The switch (section 5.2) |

Event: `update://changed` with the full `UpdateStatus`, sent with `AppHandle::emit` and not through `EventSink`: it must also work while the core stops. At most 4 progress events in a second.

No bus tool gives an agent access to the updater.

## 5. The check

### 5.1 The schedule

- The first check is 10 s after `core://ready`. The next one is 6 hours after the last one. The service looks at the wall clock each 10 minutes, so that a computer that slept checks soon after it wakes.
- A failed check is one line in the log and `last_check.ok = false`. It shows nothing outside the settings. The next check is after 6 hours.
- A check does not replace the offer while a step after `Idle` runs.
- The plugin compares the versions: only a newer version is an offer. `0.3.0-rc.1` is older than `0.3.0`.
- The notes are plain text in the UI. The UI does not render them as Markdown and makes no link of them.

### 5.2 The switch

"Check for updates", on by default (decision D6). It is in `app_meta`, key `settings.updates`: `{ "autoCheck": true, "skippedVersion": null }`.

Off means that the app sends no request at all: the schedule stops, a running check or download ends, and `check_for_update` and `start_update` are refused. The button "Release page" still works: it opens the browser. The service reads the switch before each request, not only at the start. When the switch cannot be read, the app sends no request.

### 5.3 What a request holds

A `GET` of a public file. It has the header `User-Agent: tauri-plugin-updater/<version of the plugin>`. It has no identifier, no app version and no room data. GitHub sees the IP address.

## 6. The packages

`place.rs` decides the action from the package type (`tauri::utils::platform::bundle_type`) and the place. The core decides it at the check, again at `start_update`, and again after the download, before it stops an agent.

| Package | Condition | Action |
| --- | --- | --- |
| macOS app | The path has no `/AppTranslocation/`, and the user can write the bundle and its folder | `Install` |
| macOS app | A read-only or translocated place | `OpenPage(ReadOnlyPlace)` |
| macOS app | No write access | `OpenPage(NoWriteAccess)` |
| Windows, NSIS | - | `Install` |
| AppImage | `$APPIMAGE` names a regular file, and the user can write its folder | `Install` |
| AppImage | Else | `OpenPage(AppImageMissing)` or `OpenPage(NoWriteAccess)` |
| `.deb` | - | `OpenPage(DebPackage)` |
| Else | - | `OpenPage(UnknownPackage)` |

The check for write access is `access(W_OK)`. It is `unsafe`, so it is `platform::can_write` in `process/platform/unix.rs`, with an equal function in `windows.rs`.

`latest.json` has only the exact keys `darwin-aarch64-app`, `windows-x86_64-nsis` and `linux-x86_64-appimage`. It has no key `linux-x86_64`: the plugin of a `.deb` falls back to that key and would get the AppImage. A `.deb` build sets the target `linux-x86_64-appimage` for the check only, so that it sees the new version. If a fault still calls `install` there, the plugin refuses the file, because it is not a Debian package.

### 6.1 macOS

The plugin unpacks the new bundle in a temporary folder on the same volume and swaps the two bundles in one step (`renamex_np`). When macOS answers "permission denied", the plugin asks for an administrator password through AppleScript. We do not want this dialog. The write check above prevents it for a normal lack of rights. "App Management" can still cause it (S1 shows if it does). A cancel of the dialog is a failed install.

macOS does not check the origin of the new version: the app has no Developer ID. The check of our signature is the only one.

### 6.2 Windows

The plugin writes the installer in a temporary folder, starts it with `/P /UPDATE /R`, and ends the process with `exit(0)`. The installer shows a progress window and starts the new app. It needs no administrator rights (`installMode: currentUser`).

- The watchdog is the same `.exe`. The installer cannot replace a file that runs. So the core ends the watchdog and waits for its end before the install (`ProcessManager::end_watchdog`, at most 2 s). Do this on each system.
- `RunEvent::Exit` does not come. The core is already stopped at that time.
- Not tested: SmartScreen and Smart App Control for the downloaded installer, and if the new app gets the environment of the old one.

### 6.3 AppImage

The plugin moves the old file to a temporary folder and writes the new file at the path of `$APPIMAGE`.

`AppHandle::restart` is not correct for an AppImage: the new process would get the variables of the old image and the open descriptors of its runtime (`docs/design-m4.md`, section 11.5). The old image would then stay mounted for the whole run of the new app. So the app starts the file itself: `platform::start_app_image(path)` uses `environment_for_programs()` and sets close-on-exec on each descriptor from 3 up. The handler of `RunEvent::Exit` calls it as its last step.

If the computer stops while the plugin writes the file, the AppImage can be damaged. The old file is then in a `tauri_current_app…` folder. The user downloads the AppImage again. The data is not affected.

## 7. The state machine

| # | State | Input | Next state |
| --- | --- | --- | --- |
| 1 | `Idle` | Schedule or `check_for_update` | `Checking` |
| 2 | `Checking` | Answer or failure | `Idle`, with or without an offer |
| 3 | `Idle` with an offer | `start_update` | `Downloading` |
| 4 | `Downloading` | Failure, a bad signature, or the switch goes off | `Idle` with `error`. The core did not change |
| 5 | `Downloading` | `cancel_update` | `Idle` |
| 6 | `Downloading` | Done. The place is not good any more | `Idle` with the new action and its reason |
| 7 | `Downloading` | Done. Hold on; no agent works | `Installing` |
| 8 | `Downloading` | Done. Hold on; an agent works | Hold off, then `Confirm` |
| 9 | `Confirm` | `confirm_update(now)` | Hold on, then `Installing` |
| 10 | `Confirm` | `confirm_update(when_idle)` | Hold on, then `Waiting`. `Installing` at once when no agent works |
| 11 | `Confirm`, `Waiting` | `cancel_update` | Hold off, then `Idle`. The package is dropped |
| 12 | `Waiting` | The last agent ends its work | `Installing` |
| 13 | `Waiting` | `confirm_update(now)` | `Installing` |
| 14 | `Installing` | Success | The app starts again in the new version |
| 15 | `Installing` | Failure | The app starts again in the old version and shows the error |

Only one step runs at a time: one lock holds the state and the package. Each step runs in a task, and a second task waits for its end. When a step panics, the second task removes the hold and sets `Idle` with an error.

`Waiting` has no time limit: a permission request can wait for the user. The UI names the agents that still work and what they wait for.

### 7.1 The hold on new turns

A new flag in the hub, in memory only. The hub handles its commands one after the other, so the answer and the flag agree.

```rust
// hub/mod.rs
HubCommand::SetUpdateHold { on: bool, reply: Reply<Vec<WorkingMember>> }
// model/enums.rs
HoldReason::AppUpdate    // "app_update"
```

- **On:** `ClaimDeliveries` answers `Held(AppUpdate)` for a member with a `pending` delivery. `ClaimUrgent` answers `Nothing`. The rule is the first one of `guardrails::claim_gate` after "no pending delivery", so that the hold does not pause a room for its budget.
- **The answer** is each active member with the state `running`, `needs_approval` or `compacting`, in each room.
- **Off:** the hub wakes each active agent of each running room.
- Messages, gate decisions and approvals work on. A post is stored, and its delivery stays `pending`.
- The hold does not change a room and writes nothing to the database. After a restart it is gone.

A compaction or a restart with handoff does not go through the claim. One that starts after the hold shows as `compacting`, and `Waiting` waits for it. In the moment between the end of a turn and the start of its compaction, no agent works, and the install can start. The compaction is then lost and comes again later, as after a normal quit.

### 7.2 The install

After `Installing` starts, the user cannot cancel.

1. Check the place again. Not good: hold off, `Idle`, with the reason.
2. Write `update.json` with `step: "installing"`. A failure: hold off, `Idle` with the error.
3. Run `Core::shutdown` (at most 5 s), then end the watchdog.
4. Run `UpdateSource::install` in a blocking task.
5. Success: write `step: "installed"` and restart.
6. Failure: write `step: "failed"` with the error and restart. The files of the old version are still there.

**What happens to a turn that runs at step 3.** The rules of a normal quit apply (`docs/design.md`, section 4.4):

- The reply in progress is lost. No message is lost.
- The deliveries of the turn go back to `pending`, with no counted attempt. After the restart the agent gets them again in its session.
- Changes in the worktree stay. The agent can thus do a part of the work two times.
- An open permission request closes. The agent asks again.
- Each child process ends. When one does not end in time, the watchdog or the startup sweep of the new version ends it.

**The one failure with no restart.** `Error::PreviousAppNotRestored` (macOS): the plugin could neither install the new app nor put the old one back. A restart would find no app. The window stays open in the state `Broken` and shows the path of the old app and the release page.

### 7.3 The restart

- macOS: `AppHandle::request_restart`. AppImage: section 6.3. Windows: the installer starts the app.
- `Core::shutdown` releases the lock of the data directory before the new process starts. When a step of the shutdown was late, the old process holds the lock until its end. So a start that finds `update.json` with `installing` or `installed` tries the lock again for at most 15 s before it shows "another copy".
- After an update the main window comes to the front one time, because macOS opens it behind other windows.
- The rooms go on by themselves, as after each start.

### 7.4 `update.json`

A file in the data directory, mode 0600, written with a rename. The new version must read it before it opens the database.

```json
{ "from": "0.2.0", "to": "0.3.0", "step": "installing", "error": null, "at": 1798561091280 }
```

At a start:

| Version that starts | Result for the UI |
| --- | --- |
| `to` | `Updated` |
| `from`, `step: "failed"` | `Failed`, with the error |
| `from`, another step | `Failed`: "The update was not installed." (for example when the user closed the Windows installer) |
| Another version | None |

The core deletes the file when the start is complete, and keeps the result in memory until the user closes it. A file that cannot be read is deleted, with a warning.

### 7.5 When the new version does not start

The app does not go back by itself. The README gives the steps: quit the app, install the earlier release, and put the database copy back (section 8.4). The next release can repair the fault only for a user who installs it by hand.

## 8. The database copy

A migration goes one way: an older version refuses the database (`VersionMissing`).

### 8.1 When

**The new version makes the copy, at its start, before its first migration.** Only the new version knows if it has a migration. This also covers an update by hand (DMG, `.deb`).

`Store::open` does this: when the database has the table `_sqlx_migrations`, and the binary has a migration that is not in it, make the copy, then migrate. A new database and an update with no migration get no copy.

### 8.2 How

1. Make the folder `<data directory>/backups/` (mode 0700) and an empty file `before-<new version>-<UTC time>.db.partial` (mode 0600), both with the private functions of `platform`.
2. `VACUUM INTO` this file, on the write connection. It includes the WAL file and leaves out the free pages. SQLite permits an empty target file.
3. `PRAGMA quick_check` on the copy, sync the file, and rename it to its name without `.partial`.
4. Delete each older copy. Delete each `.partial` file of an earlier start.

A test on this Mac: a WAL file of 303 MB with 100 MB of deleted rows gave a copy of 201 MB in 0.2 s, with mode 0600.

### 8.3 Size, failure and removal

- **Size:** at most the size of the database. Only one copy exists.
- **Failure** (for example a full disk): the app deletes the partial file, runs no migration and shows a startup error: "The app needs a copy of your database before it updates it, and there is not enough space. It needs about N MB in <folder>. Your data did not change." The user makes space and starts the app again. The earlier version can still open the database.
- **Removal:** at the first start after 30 days, or with "Delete" in the settings group "Data".
- **Delete room** also deletes the copy. The copy holds the text of the room, and the app promises that the text of a deleted room does not stay (`docs/design-m4.md`, section 8.3). The confirmation says it.

### 8.4 Going back

Only by hand, with the steps in the README: quit the app; install the earlier version; in the data directory, delete `ai-chatrooms.db-wal` and `ai-chatrooms.db-shm` when they exist, and put the copy in the place of `ai-chatrooms.db`. The messages after the update are lost.

## 9. The UI

### 9.1 The places

- **Sidebar, at the bottom:** one line "Version 0.3.0 is available" for an offer that is not skipped. It is a button. During a download it shows the progress. The app opens no dialog by itself.
- **The dialog "Update":** the version, the date, the first lines of the notes, and the buttons of the state.
- **Settings, group "Updates":** the version of the app, the switch, "Check now" with the time and the result of the last check, and the offer, also a skipped one.
- **After a restart:** one line "Updated to 0.3.0", or "The update to 0.3.0 failed" with the error and "Try again".

### 9.2 The texts of the dialog

| State | Text | Buttons |
| --- | --- | --- |
| Offer, `Install` | "Version 0.3.0" and the notes. On macOS also: "After the update, macOS can ask again for access to your folders." | **Update and restart**, Release page, Skip this version |
| Offer, `DebPackage` | "Download the new package and install it with apt." | **Open release page**, Skip this version |
| Offer, `ReadOnlyPlace` | "The app runs from a place that it cannot change. Quit it, move AI Chatrooms to the Applications folder, and start it there." | **Open release page** |
| Offer, `NoWriteAccess` or `AppImageMissing` | The path, and "Download the new version and replace this file." | **Open release page** |
| `Downloading` | "Downloading 12 of 90 MB". With no total: the count only | Cancel |
| `Confirm` | "The update is ready. These agents work now:" with the room and the name of each. "If you restart now, their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times." | **Restart when they finish**, Restart now, Cancel |
| `Waiting` | "New turns wait. The app restarts when these agents finish:" with "waits for your approval" where it is true | Restart now, Cancel |
| `Installing` | "Installing. The app restarts by itself." The page covers the window and has no button | - |
| `Broken` | "The update failed, and the app could not be put back. Your data is safe. The earlier app is at <path>." | Open release page |
| Error | "The update failed: <text>. The app did not change." | **Try again**, Release page |

- A member with the hold shows "Held: the app updates".
- The UI ignores the errors of other commands during `Installing`.
- The logic (which text, which button, the progress text) is in a file with no React, with its own tests. The styles are our CSS. No new npm package.
- No system notification in this version.

## 10. The release workflow

### 10.1 The jobs

```
macos ─┐
windows ├─> sign (the key) ─> verify ─> attest ─> release (draft)
linux ─┘
```

| Job | Permission | Secret | Runs repository or dependency code | New work |
| --- | --- | --- | --- | --- |
| `macos`, `windows`, `linux` | `contents: read` | None (as today) | Yes | `macos` also makes `AI-Chatrooms_<version>_aarch64.app.tar.gz` |
| **`sign`** | None (`permissions: {}`) | **The signing key**, in one step | **No**: no checkout, no npm, no cargo | Signs the three update files, writes `latest.json` |
| **`verify`** | `contents: read` | None | Yes | Checks the signatures with the public key of the commit |
| `attest` | As today | None | No | Attests nine files |
| `release` | `contents: write` | None | No | Uploads ten files |

The update files are the `.app.tar.gz`, the Windows installer and the AppImage. Windows and Linux use the same file as a first install.

**The macOS archive.** After the signature check of the app: `COPYFILE_DISABLE=1 tar --no-mac-metadata -czf <file> -C <folder> "AI Chatrooms.app"` (as the spike did). Then unpack it, run `codesign --verify --deep --strict` on the result, and give its name and SHA-256 as job outputs.

### 10.2 The job `sign`

- `environment: release-signing`. The two secrets are secrets of this environment, not of the repository. GitHub gives them only to a job that names the environment, only from `develop`, `main` or a tag `v*`, and only after the owner approves the run (decision D3).
- It has the same `if` as the job `release`. In a run from another ref, `sign` and `verify` do not run, and `attest` attests the build files only. GitHub skips a job when a job in its `needs` was skipped, so `attest` needs an explicit condition: the three build jobs passed, and `sign` and `verify` passed or were skipped. A failure of `sign` or `verify` must stop `attest` and `release`.
- Steps:
  1. Download the three artifacts. Compare the names and the hashes with the outputs of the build jobs (the check of `attest` today).
  2. Download `cargo-tauri-x86_64-unknown-linux-gnu.tgz` of the release `tauri-cli-v2.13.0` and check its SHA-256 (`b1c20ce3911604d27a61b7c7db67bf621e316c6e9d75f52c4b77d78c7069d42a`, from the GitHub API on 29 December 2026). Not tested: this file on `ubuntu-24.04`.
  3. **The only step with the key:** `cargo-tauri signer sign --app-version <version> <file>` for each update file. The key comes from `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. The step fails with a clear text when one is empty.
  4. With no key: write `latest.json` with `jq`. Give the name and the SHA-256 of each `.sig` and of `latest.json` as job outputs, and upload them as the artifact `release-signatures`.
- The step prints no variable. It writes no key to a file.

### 10.3 `latest.json`

```json
{
  "version": "0.3.0",
  "notes": "<docs/releases/0.3.0.md: plain text, at most 600 characters>",
  "pub_date": "2027-01-15T10:00:00Z",
  "platforms": {
    "darwin-aarch64-app": { "url": "https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.3.0/<file>", "signature": "<the text of the .sig file>" },
    "windows-x86_64-nsis": { "url": "…", "signature": "…" },
    "linux-x86_64-appimage": { "url": "…", "signature": "…" }
  }
}
```

The notes come from `docs/releases/<version>.md` in the commit. The job `macos` reads the file and gives it as an output. A release run with no such file fails.

`latest.json` itself has no signature. Section 11 has the effect.

### 10.4 The job `verify`

`scripts/verify-update-files.mjs`, with `node:crypto` only. It takes the public key from `src-tauri/tauri.conf.json` and checks:

- each signature against its file and the key;
- the signed version (`version:<version>` in the trusted comment);
- `latest.json`: exactly the three keys, each URL has this repository, this tag and the right file name, and each signature equals its `.sig` file.

It finds a wrong key in the environment before a release exists. The owner uses the same script to test a backup (section 13).

### 10.5 Attestation, checksums and the draft

- `attest` takes the four files of today, the `.app.tar.gz`, the three `.sig` files and `latest.json`. It checks each hash against the output of the job that made the file.
- `SHA256SUMS` holds the same nine files.
- `release` adds `--prerelease` when the version has a `-` (section 12.4).
- The text of the draft gets one line on the update from the app. For `v0.2.0` it also says: "Version 0.1.0 has no updater. Install 0.2.0 by hand one time."
- An installed app sees a release only after the owner publishes it. Publish it with "Set as the latest release" on. **Never delete `latest.json` from the latest release**, except to stop a bad update.

**To stop a bad update:** delete `latest.json` from the release. The apps then see no update. Then publish a higher version with the repair.

## 11. Threat model

The updater replaces the program of the user, so a fault here affects each user. The boundary: only a package with a signature of the owner's key, for a newer version, is installed.

| # | Case | Protection | What stays |
| --- | --- | --- | --- |
| T1 | A download is changed or damaged | The signature is checked after the download and again at the install | None known |
| T2 | Someone can change `latest.json` or the files of a release, but does not have the key | The signature. No package without it is installed | The person can hide an update, show a false version and notes, or stop the download. Notes are plain text, with no link |
| T3 | An old release with a known fault is announced as a new one | `requireSignedVersion`, and only a newer version is an offer | None known |
| T4 | Someone has the signing key and can change a release | The key is only in one environment, with an approval, and in the backup of the owner | **Such a person can install a program on each computer that updates.** The key cannot be revoked. The answer: delete `latest.json`, tell the users, and publish a version with a new key for an install by hand |
| T5 | The owner loses the key | A backup in two places, tested one time (section 13) | No installed app can update again. Each user installs one version by hand |
| T6 | A dependency or a tool of a build job changes the program before the signature | Lockfiles, pinned actions, checked tools, no secret in the job. The dependency cannot read the key | The signature proves who released the file, not that its code is good. This is also true for a download by hand |
| T7 | The tool that signs is changed | Pinned by SHA-256; the job runs no other code | A fault in the pinned version itself |
| T8 | The webview runs text of an agent as code | The webview has no permission of the plugin and gives no URL, path or version to install | It can start a true update, which stops the agents |
| T9 | An agent wants to start or stop an update | No bus tool for it | An agent with Full auto runs as the user and can change the files of the app without the updater |
| T10 | `AICHATROOMS_UPDATE_ENDPOINT` is set by another program | The signature and `https`; a log line | As T2. A program that can set it already runs as the user |
| T11 | On Windows, another program changes the installer between the check and its start | A new temporary folder of the user | A program of the same user can do it. It can also change the installed app |
| T12 | The database copy shows the text of the rooms | The modes of the database (0700 and 0600); one copy; 30 days; Delete room deletes it | As for the database itself |
| T13 | GitHub learns who uses the app | No identifier; the switch | The IP address and the time of a check |

## 12. Tests

### 12.1 Unit and core tests (each PR, each system)

- `place.rs`: each row of section 6, and an unknown build never gives `Install`.
- `UpdateService` with a fake `UpdateSource`, a fake `AppLife` and a manual clock: each row of section 7; the switch off gives zero calls of the source, also at the start and during a download; a second `start_update` is refused; a panic in a step removes the hold.
- The hold, with the real hub and `FakeDriver`: no turn starts between "on" and "off"; a post in this time is stored; "off" wakes each member; a claim that comes first is in the answer. `tests/hub_property.rs` gets the hold as a new input, and no delivery is lost.
- The install order: `update.json`, the end of the core, no live child, the end of the watchdog, `install`, the restart. Also with a turn that runs: its delivery is `pending` with no counted attempt.
- `record.rs`: each row of section 7.4, a damaged file, and the wait for the lock.
- `store/copy.rs`: no copy for a new database or with no new migration; the content and the mode; a failure leaves the database at its old version; one copy stays; 30 days; Delete room.
- The configuration: `requireSignedVersion` is true, no `dangerous…` key, no `allowDowngrades`, one `https` endpoint, no updater permission in `capabilities/`. `tests/architecture.rs`: only `update/source.rs` names the plugin.
- The UI: each text and button of section 9.2 from an `UpdateStatus`.

### 12.2 The fake update server (`src-tauri/tests/update_server.rs`)

The real plugin against an `axum` server on loopback. The test makes a new key at each run (the crate `minisign`, a dev-dependency) and gives the public key to the builder. No key is in the repository. A test build is a debug build, so the plugin permits `http`.

Cases: 404; 500; not JSON; no key for this package; the same version; an older version; a good package; one changed byte; another key; a signature with no version; an old package announced as a new one; the connection stops in the middle; no `Content-Length`; a body over the limit; a server that never answers; a redirect, as GitHub makes one. On macOS and Linux also a real install in a temporary folder (`executable_path`).

### 12.3 The update smoke test (`.github/workflows/update-smoke.yml`, started by hand)

On `macos-15`, `windows-2025` and `ubuntu-22.04`: build the app as 0.0.1 and 0.0.2 with a throwaway key (debug builds, `--config`), install 0.0.1, start it with a temporary data directory and the local server, and start the update. A debug build starts it with `AICHATROOMS_UPDATE_NOW=1`, because the test has no click. Check: the log has "the core is ready" with version 0.0.2, the old process and its watchdog are gone, and the data directory is the same. The workflow has no secret.

Run it before each release that changes the updater, Tauri or the plugin.

### 12.4 The proof before the release (a person)

`v0.2.0` is the first version with the updater. If its updater does not work, each user must install by hand again. So prove it before `v0.2.0` is public, with two pre-releases (decision D4):

1. Make `0.2.0-rc.1` and `0.2.0-rc.2` with the release workflow and the real key. Publish both as pre-releases. `releases/latest` does not give them, so no user sees them.
2. Install rc.1 from the browser, as a user does.
3. Start it with a throwaway data directory and the endpoint of rc.2. On macOS:

   ```sh
   open --env AICHATROOMS_DATA_DIR="$HOME/aichatrooms-update-test" \
     --env AICHATROOMS_UPDATE_ENDPOINT=https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.2.0-rc.2/latest.json \
     "/Applications/AI Chatrooms.app"
   ```

   Windows (PowerShell) and Linux: set the two variables in the terminal, and start the app from it.
4. Make a room with one agent, and give it a task that takes some minutes. Click **Update and restart**.
5. Check: the question names the agent; "Restart when they finish" waits; the app starts again as rc.2; the room goes on; the settings show rc.2; no process of rc.1 is left; the database copy exists only when rc.2 has a new migration.
6. Do it one time with "Restart now", and one time with the network off during the download.
7. Do steps 2 to 5 on macOS, on Windows and with the AppImage. The `.deb` must open the release page.
8. Write the result in `docs/drivers.md`. Then make and publish `v0.2.0`. Delete the pre-releases.

Not tested: the version text `0.2.0-rc.1` in the NSIS installer and in the `.deb` (`dpkg` sorts it after `0.2.0`).

The last line of "Done when" in #485 (a true update from one release to the next) comes with the first release after `v0.2.0`.

## 13. The signing key: steps for the owner

Do this in your own terminal, not in an agent session. No agent makes, reads or stores the key. Do not use the key of `vibe-code`.

**Make it**

1. `mkdir -m 700 ~/aichatrooms-signing`
2. `pnpm --dir <worktree> tauri signer generate -w ~/aichatrooms-signing/updater.key`. Type a long new password from your password manager. The command makes `updater.key` (private) and `updater.key.pub` (public).

**Back it up**

3. Put `updater.key` and the password in your password manager.
4. Put a second copy of `updater.key` on a medium that is not on this computer, for example a USB drive in another place. Keep the password in another place than this copy.
5. Test the backup. Copy the file back from the password manager to `~/aichatrooms-signing/restored.key`. Then sign a test file with it:

   ```sh
   echo test > ~/aichatrooms-signing/test.txt
   pnpm --dir <worktree> tauri signer sign -f ~/aichatrooms-signing/restored.key --app-version 0.0.0 ~/aichatrooms-signing/test.txt
   node <worktree>/scripts/verify-update-files.mjs --file ~/aichatrooms-signing/test.txt --version 0.0.0 --pubkey ~/aichatrooms-signing/updater.key.pub
   ```

   The last command must say that the signature is good. (Issue U6 adds this script.)

**Store it**

6. On GitHub: **Settings**, **Environments**, **New environment**, `release-signing`.
7. **Required reviewers:** add yourself. Leave "Prevent self-review" off.
8. **Deployment branches and tags:** "Selected branches and tags". Add the branches `develop` and `main` and the tag `v*`.
9. Set the two secrets of the environment. The second command asks for the value:

   ```sh
   gh secret set TAURI_SIGNING_PRIVATE_KEY --env release-signing --repo adam-hanna/ai-chatrooms < ~/aichatrooms-signing/updater.key
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --env release-signing --repo adam-hanna/ai-chatrooms
   ```

10. Check that `gh secret list --repo adam-hanna/ai-chatrooms` (the secrets of the repository) does **not** show them.
11. Send the text of `updater.key.pub` to the agent of issue U6. This text is public.
12. When a release run with the key passed, delete `~/aichatrooms-signing`.

**At each release:** the run stops at the job `sign`. Open the run, check the commit, and click **Review deployments**, **Approve**.

## 14. Differences from vibe-code

| Subject | vibe-code | Here |
| --- | --- | --- |
| The question | Before the download. A turn that starts later is stopped | After the download. The hold is short |
| A turn in progress | Stop it | Stop it, or wait for its end |
| A failed install | Start the host again in the same process | Restart the app in the old version: the core cannot start two times in one process |
| The state | In the UI | In the core. The UI shows `UpdateStatus` |
| An old release announced as new | Not covered | `requireSignedVersion` |
| `linux-x86_64` in `latest.json` | The AppImage | No such key |
| The signing key | In the build jobs | In a job of its own |
| The restart of an AppImage | `restart()` | Our own start with a clean environment |
| The database | No copy | A copy before a migration |

## 15. Decisions for the owner

| # | Decision | Recommendation | Why |
| --- | --- | --- | --- |
| D1 | macOS updates itself with the ad-hoc signature? | **Yes, if S1 passes.** Else macOS opens the release page | The spike works. `/Applications` and the folder dialogs are not tested. The cost for the user: macOS probably asks for each folder again after each update. Only a Developer ID removes this |
| D2 | What does the app offer when an agent works? | **Both "Restart when they finish" (the first button) and "Restart now"** | A stopped turn runs again and can do work two times |
| D3 | Must you approve each use of the signing key? | **Yes.** One click for each release | Without it, each push of a tag `v*`, also by an agent, signs a release |
| D4 | Two public pre-releases (`v0.2.0-rc.1`, `-rc.2`) for the proof? | **Yes.** Delete them after it | It tests the true files, the true key and GitHub. The other way, a local server, does not test GitHub |
| D5 | The database copy: one copy, 30 days, deleted with Delete room, and no start when the copy fails? | **Yes** | It is the only way back after a migration. The cost: disk space of at most one more database for 30 days |
| D6 | The check is on by default, with no question at the first start? | **Yes.** The README and the settings say what it sends | It is one request with no identifier. The other way is a question at the first start |
| D7 | Where do the two backups of the key and the password go, and who else can get them? | **Your password manager, and one offline copy** | A lost key ends the updates of each installed app. Only you can choose the places |

## 16. The issues

These are drafts. They are not on GitHub. Common rules for each issue:

- The common rules of `docs/design-m4-issues.md` apply, with this document in the place of `docs/design-m4.md`.
- Edit only the files in "Owns". List each other file at the top of the PR description.
- No test uses the real key, the real endpoint or the real data directory. No agent makes the real key.
- The PR says "Part of #485". Only the last one closes it.

| Wave | Issue | Size | Depends on | Risk |
| --- | --- | --- | --- | --- |
| 0 | S1 owner step: the macOS spike by hand | - | - | - |
| 0 | S2 owner step: the decisions of section 15 | - | - | - |
| 1 | U1 contracts, settings, stubs | M | S2 | |
| 2 | U2 the database copy | M | U1 | High: user data |
| 2 | U3 the plugin, the place, the fake server | M | U1, S1 | High |
| 2 | U4 the hold | M | U1 | High: the hub |
| 2 | U6 the release workflow | M | U1 | High: the key |
| 3 | U5 the state machine and the install | L | U2, U3, U4 | High |
| 3 | U7 the UI | M | U1 | |
| 4 | U8 the update smoke test | M | U5, U6 | |
| 4 | S3 owner step: the key (section 13) | - | U6 | - |
| 5 | U9 the documents | S | U5, U7 | |
| 5 | S4 owner step: the proof (section 12.4) | - | all | - |

### U1 Contracts, settings and stubs

- **Goal.** The types, commands and events of section 4, with stubs, so that the other issues own separate files.
- **Read first.** Sections 3, 4, 5.2, 7.1 and 7.4; `AGENTS.md`, "Parallel work".
- **Contract.** Each type of 4.1 with its binding; the traits of 4; `HubCommand::SetUpdateHold` and `HoldReason::AppUpdate`; the signatures `ProcessManager::end_watchdog`, `platform::can_write` and `platform::start_app_image`; `store::copy`. A stub returns `NotImplemented`.
- **Build.** The key `settings.updates` for real. The dependency `tauri-plugin-updater ~2.14.1`, registered with no permission for the webview. The configuration of section 3 with a throwaway public key (its private key is deleted at once), and the configuration test of 12.1. The commands and the event.
- **Owns.** `src-tauri/Cargo.toml`, `Cargo.lock`, `tauri.conf.json`, `lib.rs`, `update/mod.rs` (the types), `model/**`, `src/bindings/**`, `command_list.rs`, `commands.rs`, `commands/update.rs`, `events.rs`, `store/settings.rs`, `store/mod.rs` (the module line), the signatures in `hub/mod.rs`, `hub/actor.rs`, `process/manager.rs` and `process/platform*`, `src/core/**`, `src/state/**`, `src/features/members/memberText.ts` (the text of the hold).
- **Acceptance.** `pnpm check` and `pnpm bundle` pass, and CI on each system. The app sends no request. A test proves that `capabilities/` has no updater permission.
- **Wave 1, size M. Live: no.**

### U2 The database copy

- **Goal.** Section 8.
- **Read first.** Section 8; `docs/design-m4.md`, sections 8.3 and 9; the module documentation of `store/mod.rs`.
- **Build.** `store/copy.rs`, its call in `Store::open_with_clock` before the migrator, the startup error, the removal after 30 days, "Delete" and the size in the group "Data", and the change of Delete room.
- **Owns.** `store/copy.rs`, `store/mod.rs`, `error.rs`, `commands/data.rs`, `model/view.rs` (`DataInfo`), `src/features/settings/DataGroup.tsx` and its test, the text of the Delete room dialog.
- **Acceptance.** The tests of `store/copy.rs` in 12.1. A test with the database of the migrations of `v0.1.0` and one added test migration. A full disk is simulated with an error of the copy step. The file is private on Windows too.
- **Wave 2, size M, high risk. Live: no.**

### U3 The plugin, the place and the fake update server

- **Goal.** Sections 3, 5.3 and 6, and the test server.
- **Read first.** Sections 2, 3, 6 and 12.2; the source of `tauri-plugin-updater` 2.14.1 (`updater.rs`); `update.rs` of `vibe-code`.
- **Build.** `update/source.rs` with the time and size limits and the endpoint variable; `update/place.rs`; `platform::can_write` and `platform::start_app_image`; `tests/update_server.rs`.
- **Owns.** `update/source.rs`, `update/place.rs`, `process/platform.rs`, `process/platform/unix.rs`, `process/platform/windows.rs` (the two functions), `tests/update_server.rs`, `tests/architecture.rs`, `Cargo.toml` and `Cargo.lock` (the dev-dependency `minisign`).
- **Acceptance.** Each case of 12.2 and each row of section 6. A test of `start_app_image` with a stand-in program: no variable of the image and no descriptor from 3 up reaches it. `unsafe` only in `process/platform*`. If S1 failed, the macOS rows give `OpenPage`.
- **Wave 2, size M, high risk. Live: no.**

### U4 The hold on new turns

- **Goal.** Section 7.1.
- **Read first.** Section 7.1; `docs/design-m2.md`, sections 5.5, 5.6 and 6.2; `docs/design-m4.md`, section 7.4; `docs/design-m5.md`, section 16.
- **Build.** The flag, the answer, the rule in `claim_gate`, the claim of urgent messages, the wake at "off", and the supervisor side of the new reason.
- **Owns.** `hub/actor.rs`, `hub/guardrails.rs`, `hub/members.rs` (`claim_urgent`), `hub/mod.rs`, `supervisor/machine/**` (only where a match on `HoldReason` needs it), `tests/hub_property.rs`.
- **Acceptance.** The hold tests of 12.1. A moderator with a gate item is held too, and its time limit still works. The hold writes no row. The state machine tests with 200 000 cases pass one time locally.
- **Wave 2, size M, high risk. Live: no.**

### U5 The state machine and the install

- **Goal.** Sections 5.1, 5.2, 7.2, 7.3 and 7.4.
- **Read first.** Sections 4 to 7; `docs/design.md`, sections 4.4 and 4.5; `instance.rs`; `lib.rs`.
- **Build.** `UpdateService`, `record.rs`, the real `AppLife`, `end_watchdog`, the wait for the lock, the restart of each package, the window to the front, `AICHATROOMS_UPDATE_NOW` in debug builds only.
- **Owns.** `update/mod.rs`, `update/record.rs`, `commands/update.rs`, `lib.rs`, `state.rs`, `instance.rs`, `process/manager.rs`, `process/watchdog.rs` (`end_watchdog`), `tests/update_service.rs`.
- **Acceptance.** The service, order and record tests of 12.1. With the switch off, a test counts zero requests at the server of U3. A cancel works in each state that permits it. No path leaves the hold on without an install.
- **Wave 3, size L, high risk. Live: no.** For a smaller first version, "Restart when they finish" (rows 10, 12 and 13) can be a PR of its own.

### U6 The release workflow

- **Goal.** Section 10.
- **Read first.** Sections 10, 11 and 13; the head of `release.yml`; `scripts/release-linux.mjs` (the checked downloads).
- **Build.** The archive of macOS; the jobs `sign` and `verify`; the changes of `attest` and `release`; `scripts/verify-update-files.mjs` with its tests; `docs/releases/0.2.0.md`; the pre-release rule. Later, in one small commit: the public key of the owner in `tauri.conf.json`.
- **Owns.** `.github/workflows/release.yml`, `scripts/verify-update-files.mjs` and its test, `docs/releases/**`, `tauri.conf.json` (`pubkey` only).
- **Acceptance.** A run from the branch with `draft_release` off passes, and `sign` does not run. No step but one names a secret of the key. A review of each expression with `secrets.`. The verify script refuses: a changed file, another key, no version, a wrong version, a fourth platform key, a URL of another repository. The first run of `sign` is with the owner, after S3.
- **Wave 2, size M, high risk. Live: no.**

### U7 The UI

- **Goal.** Section 9.
- **Read first.** Sections 4.1, 4.2, 5.2 and 9; `docs/design-m4.md`, section 14.
- **Build.** The sidebar line, the dialog, the group "Updates", the result line, and the page of `Installing` and `Broken`.
- **Owns.** `src/features/update/**`, `src/features/settings/UpdatesGroup.tsx`, `SettingsPage.tsx` (one group), `src/features/sidebar/**` (one line), `src/App.tsx`.
- **Acceptance.** Each row of 9.2 has a test. Keyboard and focus work as in the other dialogs. No inline style, no `window.confirm`. `pnpm bundle` passes.
- **Wave 3, size M. Live: no.**

### U8 The update smoke test

- **Goal.** Section 12.3.
- **Read first.** Section 12.3; `spikes/updater/run.mjs`; the three `scripts/release-smoke*.mjs`.
- **Owns.** `.github/workflows/update-smoke.yml`, `scripts/update-smoke.mjs`, `package.json` (one script line).
- **Acceptance.** One passing run on each system. The PR gives the links. The script stops only processes that it started. The workflow has no secret. After it passes, delete `spikes/updater/` (section 2 keeps the results).
- **Wave 4, size M. Live: no.**

### U9 The documents

- **Goal.** The README ("Updates", with the ways back of 7.5 and 8.4, and what a check sends), the PRD marks "not built yet", `AGENTS.md` (the layout, the test variables, the release steps, the rule "only `update/source.rs` sends a request"), `docs/windows.md`, and `docs/design-m4.md`, section 11.4.
- **Owns.** These files.
- **Acceptance.** No document says that the app has no updater. The README says that `v0.1.0` must be replaced by hand one time.
- **Wave 5, size S. Live: no.**
