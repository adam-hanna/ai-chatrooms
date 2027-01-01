# Design: the in-app updater (issue #485)

The app tells the user when a new release exists. One button downloads it, installs it and starts the app again. The owner chose this on 28 December 2026 (option (B) of `docs/design-m4.md`, section 11.4) for the release `v0.2.0`.

Status: decided by the owner on 29 December 2026 (section 15). Issue U1 (#504) put the contracts of section 4 in the code, with stubs, and the switch of section 5.2. Issue U3 (#506) built `update/source.rs`, `update/place.rs`, `platform::can_write`, `platform::start_app_image`, `platform::others_can_change` and the fake update server (sections 3, 5.3, 6 and 12.2). Issue U2 (#505) built the database copy (section 8). Issue U4 (#507) built the hold on new work (section 7.1). Issue U5 (#508) built the update service, `update.json`, the install, the restart and the wait for the lock (sections 5, 6.4 and 7); the additions of U5 to the contracts are in section 4.3. Issue U6 (#509, PR #575) built the release workflow and the scripts of section 10. The owner did owner step S3 on 31 December 2026 (section 13), and the key commit of U6 (PR #661, 31 December 2026) put `plugins.updater` with the public key of the owner in `tauri.conf.json` (section 3). Issue U7 (#510, PR #578) built the UI (section 9). Issue U8 (#511, PR #603) built the update smoke test (section 12.3). Issue U9 (#512) wrote the documents. Issue U10 (#513) built the jobs of the fixed macOS certificate (sections 6.5 and 10.2, "As built (U10)"); The owner did owner step S5 on 31 December 2026, and it passed (section 2.6). The owner did owner step S6 on 31 December 2026 (section 13), and the certificate commit of U10 (#513) put the public certificate in `src-tauri/macos-release-cert.pem`. The owner step S4 (the proof of section 12.4 with the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2`) passed on macOS on 1 January 2027 (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)"). The owner decided on the same day that macOS alone is sufficient for `v0.2.0` (section 15): no person ran the update on Windows or with the AppImage. The release `v0.2.0` was published as the latest release on 1 January 2027 (section 12.4, step 9). The issues of section 16 record what they built in their own entries. Section 15 has the decisions of the owner. Section 16 has the issues. The code blocks are the contract between these issues: change one only together with this document.

`vibe-code` (`app/src-tauri/src/update.rs`, commit `1cf7236`) is the starting point. Section 14 lists what is different here.

## 1. Summary

- `tauri-plugin-updater` does the check, the download, the signature check and the install. Only the core calls it. The webview gets no permission of it.
- The app sends one request at launch and one each 6 hours. A switch stops all of them.
- The download runs while the agents work. After the download, the app always asks before it restarts. It names each agent that works.
- From the answer to the restart, no new turn starts, and the user and the moderator cannot start new CLI work. Messages are still stored.
- The new version makes a copy of the database at its first start, before it changes the database.
- macOS, Windows and the AppImage update themselves. The `.deb` opens the release page.
- Only a package with a signature of the owner's key, for a newer version, is installed. The key is a secret of a protected GitHub environment (owner decision of 29 December 2026). Only a release from a tag `v*` gets a signature, in one job with no checkout.
- When remote access is on, the app restarts only after a click at the computer.
- Decided (D10): one self-made certificate signs each macOS release, so that macOS keeps the folder permissions and the keychain access of the app after an update. A second spike shows that it keeps the keychain access (section 2.5), and owner step S5 shows that it keeps the folder permissions (section 2.6).

## 2. The macOS spike (29 December 2026)

**Result: an app with an ad-hoc signature can update itself on macOS, start again, and start later with no block.** Two points need a person: the folder permissions, and an app in `/Applications` (section 2.3).

### 2.1 The set-up

The code is in `spikes/updater/`. It is an app with its own name (`Updater Spike 485`) and its own identifier (`dev.aichatrooms.spike-updater`), with no window. Its `Cargo.lock` has `tauri` 2.13.1, `tauri-build` 2.8.1 and `tauri-plugin-updater` 2.14.1. The product locks `tauri` 2.13.0. The CLI was 2.13.0. Both versions of the spike (0.0.1 and 0.0.2) have an ad-hoc signature and the hardened runtime, as our release has. The update comes from a server on `127.0.0.1`. The key is a throwaway key that the script makes at each build.

The build step had no signing key. A later step made the archive with `tar` and signed it with `tauri signer sign --app-version`. So the spike also proves that the signature can come after the build and from another place (section 10).

The host: macOS 27.2.1, Apple silicon, APFS, System Integrity Protection on, Gatekeeper on. The app was in a folder of the user, not in `/Applications`.

### 2.2 The results

`run.mjs` prints the facts of each case and the log of the app. It asserts nothing. The agent read the logs of each run and wrote this table. The logs are not in the repository: run the spike again to get them. All eight cases ran three times; the last run used the manifest key `darwin-aarch64-app`, the key of section 6.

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
- The spike calls `AppHandle::restart`. Tauri 2.13 then starts the app again with `/usr/bin/open -n -g` (`tauri/src/process.rs`). The new process belongs to launchd and is its own responsible process. It had a variable that the old process got from `open --env`, so `AICHATROOMS_DATA_DIR` stays. The new window opens behind other windows (`-g`).
- The new process starts while the old one is still in its exit handler (section 7.3).
- `access(W_OK)` on the bundle and on its folder is false in both read-only places. So the app can know this before a download.
- The designated requirement of an ad-hoc signature is the hash of the code (`cdhash H"…"`), and it is different in 0.0.1 and 0.0.2. macOS ties a folder permission to this requirement. So we expect that macOS asks again after each update. No run has shown it.

The quarantine values were written with `xattr`. They have the bits that macOS sets after a person clicks "Open Anyway". No browser download and no click on "Open Anyway" was in the runs.

### 2.3 Not tested

| Point | Why | What we do |
| --- | --- | --- |
| The folder permission dialogs (Documents, Desktop, Downloads) before and after an update | Only a person can see and answer them | Owner step S1 |
| An app in `/Applications` | The limits of the spike forbid it | Owner step S1 |
| "App Management" of macOS 13 and later: macOS can refuse a change of an app by a program with another Team ID. An ad-hoc signature has no Team ID. An Apple document that covers this case was not found | As above | Owner step S1. The log line `preflight` shows it (section 2.4) |
| A true browser download, the first Gatekeeper dialog and "Open Anyway" | Only a person can answer them | Owner step S1 |
| The restart through the exit path of the core (`request_restart`, section 7.3). The spike used `restart` | The spike has no core | The update smoke test (section 12.3) |
| A second process of the bundle during the swap (the watchdog of the product is the same program) | The spike has no watchdog | The core ends the watchdog before the install (section 7.2). The smoke test |
| The read of the Claude Code login in the Keychain by a CLI child after an update (PRD 5 (f) was tested with one signature only) | No real CLI in the spike | The proof before the release (section 12.4) |
| The notification permission after an update | Only a person can see it | Section 12.4 |
| Windows: the installer, SmartScreen, Smart App Control, the environment of the new app | No Windows machine | Sections 12.3 and 12.4 |
| Linux: the AppImage install and its restart (section 6.3), and the target override of the `.deb` (section 6) | No Linux run of the updater | Sections 12.2, 12.3 and 12.4 |
| macOS 15 and 26, and an app that another account of the Mac installed | One host only | macOS 15: the update smoke test on the runner (section 12.3) |

The proof of section 12.4 ran on macOS on 1 January 2027 (section 12.4, "Result"). It shows that a Claude Code child reads its login after an update: the provider check gave `credential=subscription` after each update, and the agents ran turns. Its record has no fact on the notification permission. The Windows and Linux rows did not run in it (owner decision of 1 January 2027, section 15).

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

The spike never lets the plugin reach its administrator dialog: it stops when its own check fails. The line `preflight` has three checks: `openInfoPlistForWrite` (an open for writing that changes nothing), `trialSwap` (a swap of two test folders beside the bundle) and the two `access` results.

| Result | Meaning |
| --- | --- |
| The log has `installed`, then `start` with version `0.0.2`, and step 8 opens the app | The macOS path is proven. Build section 6.1 as written |
| `trialSwap` or `openInfoPlistForWrite` is `PermissionDenied` | macOS refuses the update in `/Applications`. macOS then gets `OpenPage`, as the `.deb` does, until the app has a Developer ID |
| `trialSwap` is `PermissionDenied` and `openInfoPlistForWrite` is `ok` | The product check of section 6.1 must use a folder beside the bundle, not the open |
| macOS asks a second time for Documents | As expected. The UI says it before the update (section 9.2) |

### 2.5 The second spike: one self-made certificate (29 December 2026)

The question (from the phone design, PR #502): with an ad-hoc signature, the designated requirement is the hash of the code, so it changes with each version. macOS ties the folder permissions and the access to keychain items to it. Does one self-made code-signing certificate for each release keep the designated requirement, and with it the access? No Apple account is needed.

**What ran** (`node spikes/updater/run.mjs cert`, no person, no dialog):

- The script made a certificate with `openssl` (RSA 2048, 20 years, extended key usage `codeSigning`, not trusted by the system) and a keychain of its own in `spikes/updater/run/cert/`. It never used the login keychain and changed no trust setting. The search list of keychains was the same before and after, and the script deleted its keychain at the end.
- It signed 0.0.1 and 0.0.2 with `codesign --options runtime --keychain <its keychain>`. Then 0.0.1 added an item to that keychain, updated itself to 0.0.2, and 0.0.2 read the item. User interaction was off (`SecKeychainSetUserInteractionAllowed(false)`), so a read that needs a person fails and shows nothing.
- The same steps ran with the ad-hoc pair for comparison.

| | Certificate | Ad-hoc |
| --- | --- | --- |
| Designated requirement of 0.0.1 | `identifier "dev.aichatrooms.spike-updater" and certificate leaf = H"93bc00d3…"` | `cdhash H"3ea89ba5…"` |
| Designated requirement of 0.0.2 | **The same** | `cdhash H"47c3b444…"` (another one) |
| `codesign --verify --deep --strict` | Valid | Valid |
| The update installs and the app starts again | Yes | Yes |
| 0.0.2 reads the item of 0.0.1 | **Yes, with no question** | **No**: `-25293` (the access control of the item refuses the new code). With user interaction on, macOS would ask a person. Not observed |
| `spctl --assess` | Rejected | Rejected |

**Not tested by this spike:** the login keychain and the items of a CLI (the spike used a keychain of its own), the change from an ad-hoc version to a certificate version (expected: one more round of questions, one time), and a renewal of the certificate (a new certificate is a new requirement: one more round of questions). Owner step S5 tested the folder permissions and a first start with a quarantine attribute after this spike (section 2.6).

**What the certificate does not do:** Gatekeeper still blocks the first start of a downloaded copy, as today ("Open Anyway"). The certificate is not trusted by macOS and the app is not notarized. Only a Developer ID changes that.

### 2.6 Owner step S5 (about 10 minutes, no turn)

Do this before issue U10. It needs a certificate in a keychain that the owner chooses, so only the owner runs it.

1. Make the throwaway certificate and the two signed versions. In a new worktree, first run `pnpm --dir <worktree> install` and `node <worktree>/spikes/updater/run.mjs build` (S1, step 1). Then run `node <worktree>/spikes/updater/run.mjs cert`. It makes the certificate with the commands of owner step S6 (section 13, with `/usr/bin/openssl`), so that S5 tests the certificate that S6 makes, and it stops when the certificate does not have the extensions that the job `macos_sign` checks. It prints the designated requirement of each version: the two `cert` lines show the same `certificate leaf`. The bundles are in `<worktree>/spikes/updater/run/cert/cert/0.0.1/` and `…/0.0.2/`. The script deletes its own keychain at the end, also after a failure (for example when port 48485 is in use) and on Control-C; the bundles keep their signature. The script never changes the search list of keychains. When it prints `search list as before: false`, run `security list-keychains -d user`. If the list names `spike.keychain-db`, run `security delete-keychain <worktree>/spikes/updater/run/cert/spike.keychain-db`. Another change of the list comes from another program at the same time, not from the script. Use the same command when the script was stopped with no clean-up (for example by `kill -9`).
2. Run `tccutil reset SystemPolicyDocumentsFolder dev.aichatrooms.spike-updater`, so that no answer of S1 stays. Then run owner step S1, steps 2 to 9, with these two bundles in place of the ad-hoc ones: in step 3, add `--cert` to the command, `node <worktree>/spikes/updater/run.mjs manual ~/Documents/updater-spike-test --cert` (issue U10 added `--cert`). Before it serves the DMG, the script prints the designated requirement of the two bundles: both lines must name the same `certificate leaf`. The DMG then has the 0.0.1 of the certificate, and the update is its 0.0.2.
3. Write down if macOS asks for Documents a second time after the update.
4. Clean up as in S1, step 10.

| Result | Meaning |
| --- | --- |
| No second question for Documents | The certificate keeps the folder permissions. D10 can be "yes" |
| A second question | The certificate keeps only the keychain access. D10 still helps the phone, not the folders |
| The update does not install (no `installed` in the log, or a dialog about modifying apps) | S1 proved the self-update in `/Applications` only with the ad-hoc signature. A certificate signature changes it: stop, and tell the agent of U10 before the first release with the certificate |

**Result: passed (the owner, 31 December 2026).** The host: macOS 27.2.1, as in section 2.1. The owner ran `run.mjs manual <a folder in Documents> --cert`. So the DMG had the 0.0.1 of the throwaway certificate, and the update was its 0.0.2 (the server served the manifest `cert-good.json`). The owner downloaded the DMG with a browser, so the first start had the quarantine attribute. The facts come from the statement of the owner and from the log `run/manual.jsonl`. The log is not in the repository: it holds a quarantine value with an ID.

| Step | Fact |
| --- | --- |
| The first start of 0.0.1 | macOS asked for Documents one time. The read of the folder took 2.7 s: the time of the click |
| `preflight` | `openInfoPlistForWrite` ok, `trialSwap` ok, the bundle and its parent folder writable |
| The update | `found` 0.0.2, `downloaded`, `installed` |
| The first start of 0.0.2, from `/Applications` | It read the Documents folder in 12 ms, with no question |
| Two more starts of 0.0.2 by the owner | Each one started and read the folder (12 ms and 16 ms). macOS blocked none of them |
| Other dialogs | The owner saw no other dialog and no other permission request |

By the table above: macOS did not ask a second time for Documents, so the certificate keeps the folder permissions. The update installed, so the self-update in `/Applications` also works with a certificate signature. Still not tested: the change from an ad-hoc version (such as `v0.1.0`) to the first certificate version (expected: macOS asks one more time), a new certificate (expected: macOS asks again), the login keychain and the items of a CLI, and the other protected places (only Documents ran).

## 3. Versions and configuration

| Part | Version | Checked on 29 December 2026 |
| --- | --- | --- |
| `tauri-plugin-updater` | `~2.14.1` | The newest stable version. It needs `tauri ^2.12` and `tauri-plugin ^2.7.1`; we have 2.13.0 and 2.8.1. The 3.0 versions are alpha: do not use them |
| `tauri`, `@tauri-apps/cli` | 2.13.0, no change | 2.13.1 exists. An update is a separate PR |
| Rust | 1.100.1, no change | The crate of the plugin needs 1.90 |

Do not go below 2.14.0. Version 2.13.2 made the macOS install safe (one atomic swap, and the old app comes back after a failure). Version 2.14.0 checks the signature again in `install`.

`src-tauri/tauri.conf.json`, from the commit with the owner's public key (section 13, U6; PR #661, 31 December 2026):

```json
"plugins": {
  "updater": {
    "pubkey": "<the public key of the owner>",
    "endpoints": ["https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json"],
    "requireSignedVersion": true,
    "windows": { "installMode": "passive" }
  }
}
```

- **No other key goes in this section before that commit.** Until then, the core does not register the plugin, the status says "Updates are not set up in this build", and the app sends no request. A public key whose private key is lost must never ship: an app with it can never update.
- `requireSignedVersion` stops an old release that is announced as a new one. We can set it from the first release, because no older signature exists.
- Do not set `allowDowngrades` or a `dangerous…` key. A test checks this.
- Do not set `bundle.createUpdaterArtifacts`. With it, `tauri build` needs the signing key in the build job.
- `releases/latest` never gives a draft or a pre-release.

**The test endpoint.** `AICHATROOMS_UPDATE_ENDPOINT` replaces the endpoint. A release build accepts only a URL that starts with `https://github.com/adam-hanna/ai-chatrooms/releases/`. A debug build also accepts `http` on a loopback address. A value that is not valid is ignored, with a warning. The log names the URL at each start with the variable. The signature check stays, so the variable can lead only to a package that the owner signed.

**The addresses of each request** (`update::source::UrlRules`, issue U3). The source applies one rule to each address that it asks, also the endpoint of `tauri.conf.json` and the `url` of the package in `latest.json`:

- The manifest and the package: the URL starts with the release prefix above, with `https`, the host `github.com`, no port and no user. A debug build also permits `http` or `https` on a loopback IP address (not a host name). The URL is compared after the parser removed `..` segments. A URL with a brace (`{`, `}`, `%7B`, `%7D`) is refused: the plugin replaces `{{current_version}}`, `{{target}}` and `{{arch}}` in an endpoint, and a request must not hold the version of the app (section 5.3). A `latest.json` whose package URL breaks the rule is no offer (a failed check).
- A redirect: `https` to each host, or in a debug build also a loopback IP address. At most 10 redirects. A release build also sets `https_only` on the client: a second layer behind the address rules, with its own unit test (a plain `http` request of the release client fails before it connects). The rule permits each `https` host on purpose: GitHub serves the files of a release from other hosts (`release-assets.githubusercontent.com` today, other hosts before), and a list of hosts that GitHub changes would stop each update for good. The signature protects the package.
- Only a loopback endpoint turns off the system proxy for its requests.

A debug build with no `AICHATROOMS_UPDATE_ENDPOINT` never checks.

## 4. The core module

```
src-tauri/src/
  update/
    mod.rs       UpdateService: the state machine and the schedule. No Tauri type.
    place.rs     The package type, the place of the app, and the action (pure rules).
    source.rs    UpdateSource, and its implementation with the plugin. The only file that names the plugin.
    record.rs    update.json: what the last install did.
  model/update.rs  The types of the UI boundary (section 4.1). The hub answers with `WorkingMember`, and the hub imports only `model` and `store`.
  store/copy.rs  The database copy (section 8).
  commands/update.rs
```

```rust
/// The plugin behind a trait, so that the tests need no network and no install.
#[async_trait]
pub trait UpdateSource: Send + Sync {
    /// `None`: no newer version. At most 30 s (the timeout of the builder).
    async fn check(&self) -> Result<Option<Release>, UpdateError>;
    /// Downloads and checks the signature. The source sets `Update::timeout` to
    /// 30 minutes (the plugin sets none after `check`), counts the bytes in the
    /// progress callback, and stops the task at 500 MB. The plugin keeps the whole
    /// body in memory.
    async fn download(&self, release: &Release, progress: ProgressFn) -> Result<Package, UpdateError>;
    /// Replaces the app. It blocks. On Windows it does not return after a success.
    fn install(&self, release: &Release, package: Package) -> Result<(), UpdateError>;
}

/// Stops the core and starts the app again. The app gives the real one.
#[async_trait]
pub trait AppLife: Send + Sync {
    async fn stop_core(&self) -> Result<(), StopError>;   // section 7.2, steps 3 and 4
    fn restart(&self);
}

// The types of the traits (U1, `update/mod.rs`). No Tauri type.
pub struct Release { pub version: String, pub date: Option<String>, pub notes: Option<String> }
pub struct Package { /* the bytes; Debug shows the size only */ }   // Package::new, len, into_bytes
pub type ProgressFn = Box<dyn FnMut(u64, Option<u64>) + Send>;   // (bytes so far, total)
pub enum UpdateError { NotConfigured, Off, Check(String), Download(String), TooLarge { limit: u64 },
    Signature(String), Install(String), PreviousAppNotRestored { path: String } }
pub enum StopError { ShutdownLate, WatchdogLate, ChildrenAlive { count: usize }, Other(String) }
```

**Who registers the plugin.** `update/source.rs` (U3) gives `pub fn plugin<R: Runtime>() -> impl tauri::plugin::Plugin<R>`, with the limits of section 5.3. (The builder of the plugin gives `TauriPlugin<R, tauri_plugin_updater::Config>`, not `TauriPlugin<R>`; the `impl` type keeps the name of the plugin crate out of `lib.rs`.) `lib.rs` (U5) registers it with one line, and only when `tauri.conf.json` has `plugins.updater` (`update::UPDATER_CONFIG_KEY`). No other file names the plugin crate. `update/mod.rs` declares `pub mod place;` and `pub mod source;` since U1, so U3 does not edit it.

The other contracts of U1, each a stub until the issue in brackets builds it:

```rust
// process/manager.rs (U5)
pub async fn end_watchdog(&self, limit: Duration) -> Result<(), ProcessError>;
// process/platform/unix.rs and windows.rs (U3)
pub fn can_write(path: &Path) -> std::io::Result<bool>;      // Ok(false): the system refuses;
                                                             // Err(kind ReadOnlyFilesystem): a read-only volume
pub fn start_app_image(path: &Path) -> std::io::Result<()>;  // Windows: always Unsupported;
                                                             // PermissionDenied when others_can_change gives a reason
pub fn others_can_change(path: &Path) -> std::io::Result<Option<String>>;   // section 6, "Other accounts"
                                                             // Some(reason): another account can change the entry
// process/platform.rs (U3): environment_for_programs applies the changes with this function
pub fn environment_with_changes(vars: BTreeMap<OsString, OsString>,
    changes: Vec<(OsString, Option<OsString>)>) -> BTreeMap<OsString, OsString>;
// store/copy.rs (U2, built)
pub const BACKUPS_DIR: &str = "backups";
pub const LAST_STARTED_KEY: &str = "app.lastStartedVersion";
pub const COMPLETE_START_KEY: &str = "app.completeStartId";  // a random value of each complete start (section 8.1)
pub const KEEP_DAYS: i64 = 30;
pub async fn list_copies(data_dir: &Path) -> std::io::Result<Vec<DatabaseCopy>>;   // newest first; reads the base of each copy (#574)
pub fn delete_copies(data_dir: &Path) -> std::io::Result<()>;
pub enum CopyError { NoSpace { needed_mb: u64, folder: String },
    Failed { reason: String, needed_mb: u64, folder: String } }   // From<CopyError> for Error gives Error::Startup(text)
pub struct Removed { pub older: usize, pub expired: usize, pub partial: usize }
// store/mod.rs (U2, built)
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
impl Store { pub async fn complete_start(&self) -> Result<copy::Removed>; }   // `launch` in state.rs calls it at core://ready
```

U2 changed the result of `list_copies` and `delete_copies` from `StoreResult` to `std::io::Result`: a file error is not a store error, and a new `StoreError` variant would change the exhaustive match in `commands/support.rs`. A failed copy is `Error::Startup` with the text of `CopyError`, so that `commands/support.rs` needs no change either.

The source and the place (U3). U5 makes the source with `PluginSource::new(app, SourceSettings::for_this_app())` and asks `place::action(&Place::of_this_app())`:

```rust
// update/source.rs
pub const ENDPOINT_VARIABLE: &str = "AICHATROOMS_UPDATE_ENDPOINT";
pub const CHECK_TIMEOUT: Duration;      // 30 s
pub const DOWNLOAD_TIMEOUT: Duration;   // 30 minutes
pub const MAX_PACKAGE_BYTES: u64;       // 500 000 000
pub const MAX_REDIRECTS: usize;         // 10
pub const MAX_MANIFEST_BYTES: usize;    // 1 MiB (1 048 576): the largest latest.json (issue #571)
pub enum UrlRules { Release, Debug }    // of_this_build(), allows(&Url), allows_redirect(&Url)
pub enum Endpoint { Configured, Variable(Url), Off }
pub fn choose_endpoint(value: Option<&OsStr>, rules: UrlRules) -> Endpoint;
pub struct Limits { pub check_timeout: Duration, pub download_timeout: Duration, pub max_bytes: u64 }
pub struct SourceSettings { pub endpoint: Endpoint, pub package: PackageType, pub rules: UrlRules,
    pub limits: Limits, pub executable_path: Option<PathBuf> }   // for_this_app()
pub fn manifest_key(package: PackageType) -> Option<String>;   // the exact keys of section 6
pub fn check_config(config: &serde_json::Value) -> Result<(), String>;   // refuses a weak plugins.updater
pub struct PluginSource<R: Runtime>;    // new(AppHandle<R>, SourceSettings); impl UpdateSource
// update/place.rs
pub enum PackageType { MacApp, WindowsNsis, AppImage, Deb, Other }   // of_this_build(), from_bundle(..)
pub struct Place { pub package: PackageType, pub exe: PathBuf, pub app_image: Option<PathBuf> }
pub trait PlaceChecks { .. }            // SystemChecks does the checks of section 6.1 and
                                        // platform::others_can_change
pub fn action(place: &Place) -> UpdateAction;
pub fn action_with(place: &Place, checks: &dyn PlaceChecks) -> UpdateAction;
```

More rules of the source:

- `Endpoint::Off` (a debug build with no valid variable) and a build with no `plugins.updater` give `NotConfigured` with no request.
- The source keeps the update object of the last check. `download` and `install` accept only its version.
- `download` and `install` refuse a `.deb`, an unknown build, a macOS program with no absolute path or outside an `.app` bundle, and an AppImage with no absolute path, before any request. `SourceSettings::for_this_app` gives the program for macOS and `$APPIMAGE` for an AppImage as `executable_path`, so the plugin and the checks name the same file. Without it the plugin would replace the program itself or its folder.
- The size limit: the plugin cannot stop from its progress callback, so the source drops the download at the next wait when the callback counts more than the limit, or when `Content-Length` states more. A body that came in one go is counted again after the download.
- An error text holds the text of each cause, for example the redirect rule.
- `check_config`: a `plugins.updater` with no `requireSignedVersion: true`, or with `allowDowngrades` or a `dangerous…` key that is not `false` (also in the spelling with `-` that the plugin accepts), gives `Check` with no request. A `--config` at build time or a later edit thus cannot weaken a check. The source also sets its own version rule ("newer only"), a second layer: the plugin has the same rule when no comparator is set and `allowDowngrades` is off.
- The body of `latest.json` has a size limit of `MAX_MANIFEST_BYTES`, 1 MiB (issue #571). A manifest of section 10.4 has a few KB, so the limit leaves much space and still stops a server that sends too much. The check of the plugin reads the body with `res.json()` and no limit, and it gives the source no hook for one. So the source reads `latest.json` itself, with a client of the same rules (the `User-Agent` of section 5.3, `Accept: application/json`, the time limit of the check, the redirect rule, `https_only` in a release build, and no proxy for a loopback endpoint), and gives the parsed JSON to `Updater::restore_update` of the plugin. That function applies the same rules as the check of the plugin (the target key, the version comparator of the source), and it always needs a signature that names the version (as `requireSignedVersion`). The read stops with `Check("latest.json is larger than the limit of 1048576 bytes")`: at once when `Content-Length` states more, and else when the bytes counted so far would pass the limit. A false or a missing `Content-Length` thus does not change the limit, and the source never holds more than the limit of body in memory. For more than one endpoint the source keeps the rule of the plugin 2.14.1 (review of PR #580, P3-1): `204 No Content` is no offer; a failed request, a status that is not a success, and JSON that is not a release (it does not parse as `RemoteRelease`) let the next endpoint answer; a body that fails (its read, its size or its JSON) stops the check at once. The app has one endpoint. Before it makes the client, the source installs the `rustls` crypto provider `ring` when none is installed, as the check of the plugin does. This call is necessary: the plugin builds `reqwest` with `rustls-no-provider`, a release build has no other provider, and then `reqwest::ClientBuilder::build` panics. The download of the plugin makes its client with no such step, so it also relies on this call. A test build also has `aws-lc-rs` (from the dev dependencies), so there `reqwest` has a fallback provider and no test runs the release case (section 12.2).

`UpdateService` is Tauri state of its own, next to `CoreState`: it must work after the core stopped. It starts after `core://ready`. When the start of the core failed, it does not start. (An app that cannot open its database can then not offer an update. The README names the release page for this case.)

**When the build is configured** (U5). `configured` is `true` when `tauri.conf.json` has `plugins.updater` and the source has an endpoint (`SourceSettings::for_this_app().endpoint` is not `Endpoint::Off`). A debug build with no valid `AICHATROOMS_UPDATE_ENDPOINT` is thus not configured, and the service gets `NotConfiguredSource`: it never asks the source.

### 4.1 The types of the UI boundary

```rust
pub struct UpdateStatus {
    pub current_version: String,
    pub configured: bool,                      // false: no public key in this build (section 3)
    pub auto_check: bool,
    /// The time and the result of the last check of this run of the app.
    pub last_check: Option<UpdateCheck>,       // { at: UnixMillis, ok: bool }
    pub offer: Option<UpdateOffer>,
    pub phase: UpdatePhase,
    /// The error of the last download or install that the user started.
    pub error: Option<String>,
    /// What the last install did, from update.json (section 7.4). Shown until the user closes it.
    pub last_install: Option<InstallResult>,   // Updated { from, to } | Failed { from, to, text }
    /// U5: the system of this computer, for the lines of section 9.2 that apply to one system.
    pub system: UpdateSystem,                  // "macos" | "windows" | "linux" | "other"
    /// #604: the macOS program has the ad-hoc signature (the row "Confirm, remote access on" of
    /// section 9.2), from update/signature.rs. None ("adHocSignature" absent in JSON): not macOS,
    /// or not known; the dialog then shows the general sentence of the row.
    pub ad_hoc_signature: Option<bool>,
}

pub enum UpdateSystem { Macos, Windows, Linux, Other }   // U5; UpdateSystem::of_this_computer()

pub struct UpdateOffer {
    pub version: String,
    pub date: Option<String>,                  // RFC 3339, from latest.json
    pub notes: Option<String>,                 // plain text, at most 600 characters
    pub action: UpdateAction,
    pub skipped: bool,
    /// U5: the place of the app that section 9.2 shows: the `.app` bundle on macOS, the file of
    /// $APPIMAGE, else the program. Only for NoWriteAccess, SharedPlace and AppImageMissing; else None.
    pub path: Option<String>,
}

pub enum UpdateAction { Install, OpenPage { reason: OpenPageReason } }

pub enum OpenPageReason {
    DebPackage,        // a .deb updates by download
    ReadOnlyPlace,     // a DMG or a translocated app: move it to Applications
    NoWriteAccess,     // the user, or macOS, does not let the app change its files
    SharedPlace,       // another account can change the file of the app or a folder above it
    AppImageMissing,   // the file of $APPIMAGE is not there
    UnknownPackage,    // a build that the app cannot identify
}

pub enum UpdatePhase {
    Idle,
    Checking,
    Downloading { done: u64, total: Option<u64> },
    Confirm { working: Vec<WorkingMember> },   // downloaded; the user must answer. The list can be empty
    Waiting { working: Vec<WorkingMember> },   // the hold is on; the agents finish their work
    Installing,                                // the core stops; no way back
    /// The app could not be put back (section 7.2). U5: `text` is a fixed sentence, for the log;
    /// `previous_app` ("previousApp" in JSON) is the path of the earlier app. The UI reads no path from `text`.
    Broken { text: String, previous_app: Option<String> },
}

pub struct WorkingMember { pub room: String, pub member: String, pub state: MemberState }   // the names of the room and the member

pub enum InstallResult { Updated { from: String, to: String }, Failed { from: String, to: String, text: String } }
pub struct UpdateCheck { pub at: UnixMillis, pub ok: bool }
pub enum ConfirmWhen { Now, WhenIdle }      // the argument of confirm_update: "now" | "when_idle"
```

Each enum with data has `serde(tag = "kind")`: for example `{ "kind": "open_page", "reason": "deb_package" }` and `{ "kind": "downloading", "done": 12, "total": null }`. `UpdateStatus::idle(current_version, configured, auto_check)` gives the status with no check, no offer and no error, with the system of this computer.

The status is desktop only (section 4.2): `get_update_status` is `Access::DesktopOnly`, and `update://changed` is `EventRule::DesktopOnly` and stays outside `FanoutSink`. So the path of the app in `UpdateOffer.path` and `UpdatePhase::Broken` goes only to the window of the computer. The log gets no such path above debug level.

The row "`Confirm`, remote access on" of section 9.2 needs two facts. The ad-hoc signature is in the status (`ad_hoc_signature`, issue #604). The core reads it from the code signature of its own program: the flag `CS_ADHOC` of the code directory in the `LC_CODE_SIGNATURE` blob of the Mach-O file, with `std::fs` only (no Security framework call, no child process, no `unsafe`; `update/signature.rs`). So a Developer ID build, a certificate of U10 or a new signature after the build gives the right value with no setting of the release build. A file that does not read gives `None`. The state of remote access is not in the status: the UI reads it with `get_remote_access` (`useRemoteState` in `src/features/update/facts.ts`), and the core enforces the rule of section 7.6 itself.

`DataInfo` (`model/view.rs`, section 8.3) gets one field:

```rust
pub struct DataInfo {
    pub database_path: String,
    pub log_dir: String,
    pub database_bytes: u64,
    pub copies: Vec<DatabaseCopy>,             // new: the database copies, newest first
    pub copies_error: Option<String>,          // new: the copies cannot be listed; then `copies` is empty
}

pub struct DatabaseCopy { pub target_version: String, pub made_at: UnixMillis, pub bytes: u64,
    pub base_version: Option<String> }   // new (#574): the version that last started completely in the copy
```

`base_version` (issue #574) is the base of the copy (section 8.3): the key `app.lastStartedVersion` in the copy, the version that opens it. `None` when the copy cannot be read, or when it has no such key (the last complete start was by `v0.1.0`). `list_copies` reads it with one read-only `immutable` open of each copy (the function of the keep rule, so no lock, no write and no side file), with a time limit of 2 s for each copy (`BASE_READ_LIMIT`) and of 5 s for all the reads of one list (`BASE_READS_TOTAL_LIMIT`, review of PR #580, P3-6). A copy that cannot be read in time, or that comes after the total limit, gets `None`, and the list goes on. So `list_copies` is `async` from issue #574; the copy step and the tests that need only the names use the private function `copies_by_name`.

### 4.2 Commands and events

| Command | What it does |
| --- | --- |
| `get_update_status() -> UpdateStatus` | Reads the state. Does not wait for the core |
| `check_for_update()` | A check now. Refused with `unavailable` when the switch is off or the build is not configured |
| `start_update()` | Starts the download of the offer. Refused when the action is `OpenPage` or another step runs |
| `confirm_update(when: "now" \| "when_idle")` | Only in `Confirm` or `Waiting` |
| `cancel_update()` | In `Downloading`, `Confirm` and `Waiting`: back to `Idle`. The offer stays |
| `skip_update(version)` | Hides the notice for this version |
| `dismiss_update_result()` | Removes `last_install` and `error` |
| `open_release_page()` | Opens a constant URL with the opener plugin. No URL comes from the UI or from `latest.json` |
| `set_update_settings(auto_check: bool)` | The switch (section 5.2). It keeps the skipped version and sends `update://changed` |
| `delete_database_copies()` | Deletes each database copy (section 8.3). It takes no name and no path |

`get_data_info` keeps its name and gives the new field.

U1 built `get_update_status` and `set_update_settings`; U5 built the others on the update service (U2 built `delete_database_copies`). `get_update_status` reads the memory of the service and never fails; before the start of the service `auto_check` is `false` (the switch cannot be read). The commands of this table but `set_update_settings` and `delete_database_copies` do not wait for the core. `skip_update` writes the switch only to a core that runs: with no core it answers `unavailable`. The service refuses with these kinds: `unavailable` when the build is not configured, the switch is off or the core has not started; `invalid` when the state does not permit the command; `internal` when the store or the opener fails.

Event: `update://changed` with the full `UpdateStatus`, sent with `AppHandle::emit` and not through `EventSink`: it must also work while the core stops. At most 4 progress events in a second.

**Only at the computer.** Each command of this table and the event are desktop only in the surface of the phone design (`docs/design-phone.md`, sections 5.1 to 5.3): `Access::DesktopOnly` for each command, `EventRule::DesktopOnly` for the event. `update://changed` stays outside `FanoutSink` (phone design 6.2), so no phone gets it. The bridge of the phone design refuses a call of such a command from a phone with `invalid` and "This action works only at the computer." (phone design 6.1). The updater code thus does not need to know where a request comes from. U1 merges before the phone issue 0.1, so 0.1 writes these entries. A later command of the updater adds its own entry, and the test of phone design 5.1 forces it.

No bus tool gives an agent access to the updater.

### 4.3 The contracts that U5 added

```rust
// update/mod.rs
pub struct UpdateService;                        // Clone; Tauri state of the app (lib.rs)
pub struct ServiceParts { pub current_version: String, pub configured: bool,
    pub source: Arc<dyn UpdateSource>, pub life: Arc<dyn AppLife>, pub remote: Arc<dyn RemoteAccess>,
    pub place: PlaceFn, pub opener: Arc<dyn OpenUrl>, pub hold: UpdateHold,
    pub clock: Arc<dyn WallClock>, pub emit: EmitFn, pub timing: Timing, pub update_now: bool,
    pub ad_hoc_signature: Option<bool> }        // #604: signature::ad_hoc_signature_of_this_app()
pub struct Timing { first_check, interval, wake, poll, second_ask, progress_gap,
    hold_off_wait, hold_off_retry, install_exit_limit }   // Timing::default(): the times of sections 5.1 and 7
pub enum ServiceError { Unavailable(String), Invalid(String), Internal(String) }   // the kinds of the commands
// UpdateService: new, start(Arc<dyn UpdateCore>), status, configured, holds_exit,
// set_last_install, check_now, start_update, confirm(ConfirmWhen), cancel,
// skip(core, version), set_auto_check(core, on), dismiss, open_release_page

#[async_trait] pub trait UpdateCore: Send + Sync {          // Core implements it (state.rs)
    async fn update_settings(&self) -> Result<UpdateSettings, String>;
    async fn save_update_settings(&self, settings: &UpdateSettings) -> Result<(), String>;
    async fn set_update_hold(&self, on: bool) -> Result<Vec<WorkingMember>, HoldError>;
    fn data_dir(&self) -> Option<PathBuf>;
}
pub enum HoldError { Stopped, Failed(String) }               // HubError::Stopped gives Stopped
#[async_trait] pub trait RemoteAccess: Send + Sync {         // remote::RemoteAccess gives it (#604)
    fn is_on(&self) -> bool;                                 // RemoteState::On or Starting
    async fn stop_for_update(&self);                         // the close code Stopping, reason "update"
}
// No stand-in (issue #604): lib.rs makes one remote::RemoteAccess, manages it as Tauri state and
// gives a clone of it to ServiceParts.remote. The tests give the same type, off with no service in it.
pub trait OpenUrl: Send + Sync { fn open(&self, url: &str) -> Result<(), String>; }   // commands::OpenerUrl
pub struct NotConfiguredSource;                              // each call: NotConfigured, no request
pub type PlaceFn = Arc<dyn Fn() -> PlaceFacts + Send + Sync>;
pub struct PlaceFacts { pub action: UpdateAction, pub path: Option<String> }
pub type EmitFn = Arc<dyn Fn(&UpdateStatus) + Send + Sync>;
pub const UPDATE_NOW_VARIABLE: &str = "AICHATROOMS_UPDATE_NOW";   // lib.rs reads it only in a debug build
pub const REMOTE_STOP_LIMIT: Duration;           // 500 ms
pub const WATCHDOG_END_LIMIT: Duration;          // 3 s
pub const BROKEN_TEXT: &str;                     // the text of UpdatePhase::Broken
pub const LIST_UNKNOWN_TEXT: &str;               // row 7: the list stays unknown (issue #585)
pub const LIST_READ_TRIES: u32;                  // 5 reads, Timing::poll apart
// update/record.rs
pub const RECORD_FILE: &str = "update.json";
pub const LOCK_WAIT_AFTER_UPDATE: Duration;      // 15 s
pub enum InstallStep { Installing, Installed, Failed }
pub struct InstallRecord { pub from, pub to, pub step, pub error, pub at, pub seen }
pub struct StartFacts { pub result: Option<InstallResult>, pub after_update: bool, pub wait_for_lock: bool }
pub fn start_facts(record: Option<&InstallRecord>, version: &str) -> StartFacts;
pub fn read(data_dir) -> Option<InstallRecord>;            // changes nothing (before the lock)
pub fn read_and_clean(data_dir) -> Option<InstallRecord>;  // under the lock: a damaged file is deleted, with a warning
pub fn write(data_dir, &InstallRecord) -> io::Result<()>;   // private file, then a rename
pub fn mark_seen(data_dir, &InstallRecord);  pub fn delete(data_dir);
// state.rs
CoreConfig::with_hub_start(HubStart)             // the start of the hub (section 7.1)
pub struct UpdateAtStart;                        // the steps of update.json at a start (section 7.4):
// lock_wait(data_dir, version) -> Duration       before the lock; reads, changes nothing
// under_lock(data_dir, version) -> Self          reads again, deletes a damaged file, marks a first start seen
// hub_start() -> HubStart, result(), focus_window(), after_complete_start(data_dir)
pub struct StopLimits { pub remote, pub shutdown, pub watchdog }   // 500 ms, CORE_SHUTDOWN_LIMIT + 1 s, 3 s
pub async fn stop_core_for_update(core: &Core, remote: &dyn RemoteAccess, limits: StopLimits)
    -> Result<(), StopError>;                    // section 7.2, steps 3 and 4
pub struct TauriLife<R>;                         // the real AppLife: new(app, remote, package, executable_path)
pub struct RestartAtExit;                        // the AppImage that RunEvent::Exit starts (section 6.3)
// instance.rs
pub async fn claim_with_wait(data_dir, on_focus, wait: Duration) -> Result<Claim, InstanceError>;
// process/manager.rs
pub fn recorded_alive(&self) -> usize;           // the recorded processes that still live (section 7.2, step 4)
pub fn record_stop_for_tests(&self, pid: u32) -> bool;   // cfg(test) or the feature test-support
// process/watchdog.rs
pub fn close_and_wait(&self, limit: Duration) -> bool;   // WatchdogLink: the end of the input, then the exit
pub fn open_targets(&self) -> Vec<StopTarget>;
```

More rules of U5:

- `lib.rs` registers the plugin only with `plugins.updater`, manages `UpdateService` in `setup`, and `state::launch` starts it after `core://ready`. `state::start` reads `update.json` before the lock, only for the wait for the lock, and changes nothing then: a second copy of the app never changes the files of the first copy. Under the lock it reads the file again, before the database (section 7.4).
- Each change of the state sends `update://changed` with the full status, in the order of the changes. A refusal of a command changes nothing and sends no event.
- The hold: the service sets `UpdateHold` and then sends "on"; a step that a cancel ended sends no late "on". "Off" goes in a task that sends it again (250 ms, doubled up to 5 s) until the hub answers with no error or the hub stopped; only then the service clears `UpdateHold`. A cancel waits for it at most 5 s. The task holds the turn of the hold only for each call, not in the pause between two calls. A read of the list waits for its turn at most 2 s and then keeps the last list.
- A failed step always waits before the next try: a check that panics counts as a failed check (`last_check` with `ok: false`), and the schedule then waits for its next wake.
- `Waiting` asks the hub each 2 s (`SetUpdateHold { on: true }` again). It goes on only after two empty answers, the second about 2 s after the first. An answer that is an error is not empty.
- A failure after the stop of the core (also a panic) writes `failed` and restarts in the old version, except `PreviousAppNotRestored` (`Broken`).
- No log line of the updater above debug level holds a path: the path of the app, the reason of a shared place (it names the path and can name another account), the text of an install error and of a failed start of the AppImage go only to debug level. A test of the source text (`update::tests::no_log_line_above_debug_holds_a_path`) checks the files of the updater and `lib.rs`: each part of a log call outside its string literals, so a field before the message and a format argument after it (issue #585). A value that a message captures by name (`"{shown}"`) is a limit of a test of the source text: it does not see it.

## 5. The check

### 5.1 The schedule

- The first check is 10 s after `core://ready`. The next one is 6 hours after the last one. The service looks at the wall clock each 10 minutes, so that a computer that slept checks soon after it wakes.
- A failed check is one line in the log and `last_check.ok = false`. It shows nothing outside the settings. The next check is after 6 hours.
- A check does not replace the offer while a step after `Idle` runs.
- The plugin compares the versions: only a newer version is an offer. `0.3.0-rc.1` is older than `0.3.0`.
- The notes are plain text in the UI. The UI does not render them as Markdown and makes no link of them.

### 5.2 The switch

"Check for updates", on by default (decision D7). It is in `app_meta`, key `settings.updates`: `{ "autoCheck": true, "skippedVersion": null }`. The default is in one place, `model::DEFAULT_UPDATE_AUTO_CHECK`. A missing key or field gives the default. A value that does not parse gives `UpdateSettings::OFF` (the switch off), with a warning that names only the key.

Off means that the app sends no request at all: the schedule stops, a running check or download ends, and `check_for_update` and `start_update` are refused. The button "Release page" still works: it opens the browser. The service reads the switch before each request, not only at the start. When the switch cannot be read, the app sends no request.

### 5.3 What a request holds

A `GET` of a public file. It has the header `User-Agent: tauri-plugin-updater/<version of the plugin>`. The source sends the request of `latest.json` itself (section 4, issue #571) with the same text; a unit test compares its version with `Cargo.lock`. It has no identifier, no app version and no room data. GitHub sees the IP address.

## 6. The packages

`place.rs` decides the action from the package type (`tauri::utils::platform::bundle_type`) and the place. The core decides it at the check, again at `start_update`, and again after the download, before it stops an agent.

| Package | Condition | Action |
| --- | --- | --- |
| macOS app | The path has no `/AppTranslocation/`, the checks of section 6.1 pass, and no other account can change the program | `Install` |
| macOS app | A read-only or translocated place | `OpenPage(ReadOnlyPlace)` |
| macOS app | A check of section 6.1 fails | `OpenPage(NoWriteAccess)` |
| macOS app | Another account can change the program or a folder above it | `OpenPage(SharedPlace)` |
| Windows, NSIS | No other account can change the program or the temporary folder | `Install` |
| Windows, NSIS | Another account can change one of them | `OpenPage(SharedPlace)` |
| Windows, NSIS | The program path is not known | `OpenPage(UnknownPackage)` |
| AppImage | `$APPIMAGE` names a regular file, the user can write its folder, and no other account can change the file | `Install` |
| AppImage | Another account can change the file or a folder above it | `OpenPage(SharedPlace)` |
| AppImage | Else | `OpenPage(AppImageMissing)` or `OpenPage(NoWriteAccess)` |
| `.deb` | - | `OpenPage(DebPackage)` |
| Else | - | `OpenPage(UnknownPackage)` |

The check for write access is `access(W_OK)`. It is `unsafe`, so it is `platform::can_write` in `process/platform/unix.rs`, with an equal function in `windows.rs` (an open with the rights to write and append data, which writes nothing). `EROFS` (a DMG, a translocated app) is an error of the kind `ReadOnlyFilesystem`, and `place.rs` gives `ReadOnlyPlace` for it; `EACCES` and `EPERM` are `Ok(false)` and give `NoWriteAccess`. A macOS program outside an `.app` bundle (a development build: Tauri gives "app" as the bundle type of each macOS build) gives `UnknownPackage`.

**Other accounts** (review of PR #542, P1-2). The update writes the file of the app, and the restart starts it, by name. In a folder that another account can change, that account could put its own file at the name between the install and the restart, or change the file that the restart of a failed install starts. So `Install` needs `platform::others_can_change(path) == None` for the entry that the update replaces and the restart starts: the program in the macOS bundle (this covers the bundle and its folder), the AppImage, and on Windows the program and the temporary folder (the plugin writes the installer into a new folder there and starts it). A failed check (an error) gives `NoWriteAccess`. `start_app_image` makes the same check again and refuses with `PermissionDenied`, so the restart starts only a file that the rule covers. The rules:

- **Unix** (`process/platform/unix.rs`), for the entry and each folder above it, with `lstat`: no link (a link in the path is refused, also `/var` on macOS; a refusal that is not needed is better than a gap). The entry belongs to the user; each folder belongs to the user or root. No write for each account (`o+w`), and no write for the group (`g+w`) unless the group is a private group of the user (its name is the name of the user, it is the primary group of the user, and it lists no other member: the default of Debian and Ubuntu) or, on macOS, the group `admin` (80) of a folder of root, such as `/Applications`: its members can act as root. A sticky folder (such as `/tmp`) is permitted two or more levels above the entry, because other accounts cannot rename the folder below it, which belongs to the user or root. The folder of the entry itself is never permitted with `o+w`, also when sticky: the AppImage install frees the name for a moment, and a sticky folder lets each account make a new entry. On Linux, `g+w` with a POSIX access control list is refused (the group bits are then the mask), and so is a default access control list on the folder of the entry (the new AppImage is a new file there and would take that list). The volume of each part must keep true owners (review round 2 of PR #542, P2): on macOS a local volume (`MNT_LOCAL`) without "Ignore ownership on this volume" (`MNT_IGNORE_OWNERSHIP`: each account sees itself as the owner); on Linux only the local types `ext2/3/4`, `btrfs`, `xfs`, `f2fs`, `bcachefs`, `reiserfs`, `nilfs`, `tmpfs`, `overlayfs` and `ecryptfs`. Each other type is refused, also FAT, exFAT, NTFS through FUSE, NFS and SMB, and also ZFS (the `libc` crate has no constant for it, and the code takes no magic number from memory): a ZFS home folder gets `SharedPlace`, a refusal that is not needed. The rules are in one function with the facts as input (`part_reason`), and a table test goes through each branch on each system, also an Ubuntu home folder with the private group and `/Applications`. On macOS the check also reads the extended access control list of each part (`acl_get_link_np`, with no link followed; issue #572). An "allow" entry is a reason when it has a permission that changes the entry or the folder (write or append data, which on a folder is "add a file" and "add a folder"; delete; delete a child; write the attributes; write the extended attributes; write the list; change the owner) and names another account. "Another account" is the rule of the group bits above: the user and root are not other accounts, and a group counts unless it is the private group of the user or the group `admin` of a folder of root. `everyone` is a group (12), so it counts. An entry whose account or group the system cannot tell counts too. A "deny" entry only takes rights away and is never a reason. Two differences make the list rule stricter than the mode rule: the sticky bit does not help (a list can give "delete a child" on a sticky folder), and an entry that only a new entry inherits (`only_inherit`) counts too. A list that cannot be read is a reason, for each error but "no list" (`ENOENT`): the app then does not update itself, which is the safe result. The code declares the 7 functions of `sys/acl.h` and `membership.h` itself in `process/platform/unix.rs` (the `libc` crate does not have them), with no new crate and no program. Not checked: another account with the private group as its primary group.
- **Windows** (`process/platform/windows.rs`), for the entry and each folder above it: no link or junction; a trusted owner (the user, the system account, the administrators group or `TrustedInstaller`, whose identifier a test compares with the one that Windows gives for the name); a list of access. For the entry and its folder, no allowed entry gives another account a right to write, to add an entry, to delete, or to change the access or the owner, also an entry that only new files inherit (the installer writes new files in the folder of the program). For each higher folder, only the rights to delete, to delete a child, and to change the access or the owner count, on entries that apply to the folder itself: each user may add a folder to `C:\` but cannot rename the folder below. Deny entries are ignored, and an allowed entry of another type is a reason. The per-user NSIS install (`%LOCALAPPDATA%`) and `%TEMP%` pass; a program in a folder below `C:\` that inherits "Modify" for "Authenticated Users" does not.
- **macOS.** The swap of the plugin is one step in a private temporary folder, so the reviewer found no gap there, but the restart (`open -n -g <bundle>`) and the restart after a failed install start by name, so the rule applies to macOS too. `/Applications` (`root:admin`, `0775`) passes; a bundle in `/Users/Shared` (each account can write) or in a folder of another account does not.

`latest.json` has only the exact keys `darwin-aarch64-app`, `windows-x86_64-nsis` and `linux-x86_64-appimage`. It has no key `linux-x86_64`: the plugin of a `.deb` falls back to that key and would get the AppImage. A `.deb` build sets the target `linux-x86_64-appimage` for the check only, so that it sees the new version. If a fault still calls `install` there, the plugin refuses the file, because it is not a Debian package. No run has tested the `.deb` path.

### 6.1 macOS

The plugin unpacks the new bundle in a temporary folder beside the bundle and swaps the two bundles in one step (`renamex_np`). When macOS answers "permission denied", the plugin asks for an administrator password through AppleScript. The app cannot turn this off. **The app must find each refusal before the download, so that this dialog never shows.**

The checks, before the download and again before the stop of the core. None of them can damage the app:

1. `access(W_OK)` on the bundle and on its folder.
2. Make an empty folder beside the bundle, then remove it. The name is hidden and has 16 random hexadecimal digits. (The plugin 2.14.1 makes its temporary folders in the temporary folder of the system when it is on the volume of the app, else beside the bundle. The swap itself always needs write access to the folder of the bundle.)
3. Open `Contents/Info.plist` for writing, with no truncation, write nothing, and close it.

When a check fails, the action is `OpenPage(NoWriteAccess)`. The dialog of section 9.2 says that macOS does not let the app change itself in this place. Owner step S1 shows which check "App Management" refuses (section 2.4). If S1 shows a refusal of the swap that no check finds, macOS gets `OpenPage` for each place.

Do not copy the swap of two test folders of the spike into the product: a stop between its two steps can leave a damaged bundle.

If the swap is still refused after the checks passed, the plugin shows its dialog. A cancel is a failed install (section 7.2).

After the swap the plugin 2.14.1 runs `touch <bundle>` with `std::process::Command` (`updater.rs`, the macOS `install_inner`). This is an exception to the rule "each child process starts and stops through `process/`" of `AGENTS.md`. The orchestrator accepted it as a narrow exception on 29 December 2026 (review of PR #542, P2-3); the owner has not decided it yet. Its exact limits:

- **What runs:** the program `touch`, found by the search of `PATH` of the app (no absolute path). No command interpreter.
- **When:** only on macOS, only after a successful swap in `Update::install`, that is after the signature check of the install. `install` runs only after `Core::shutdown` and the end of the watchdog (section 7.2).
- **Arguments:** one, the path of the bundle (`extract_path`). It comes from `executable_path` of the source settings (the program of the app, `SourceSettings::for_this_app`), not from the download, the manifest or the UI.
- **Environment:** the environment of the app, inherited (`std::process::Command` with no change). On macOS the app has no package variables (the rule of PRD 5, "Linux", does not apply), so this gives no variable of an AppImage to a program.
- **Standard streams:** inherited. The plugin waits for the end (`status()`), and it ignores the result. No record, no watchdog entry.
- **Why the app cannot avoid it:** the call is inside `Update::install`, with no setting and no hook; only a fork of the plugin can remove it. The app could set `PATH` for its whole process before the install, but a change of the environment of the process is not safe in Rust 2024 (`set_var` is `unsafe`) and would also reach the restart process.

macOS does not check the origin of the new version: the app has no Developer ID. The check of our signature is the only one.

### 6.2 Windows

The plugin writes the installer in a temporary folder, starts it with `ShellExecuteW` and the arguments `/P /UPDATE /R /ARGS <args>`, and ends the process with `exit(0)`. Two settings apply:

- The updater setting `plugins.updater.windows.installMode` is `passive`: the installer shows a progress window and needs no click.
- The NSIS setting of the bundle `bundle.windows.nsis.installMode` stays `currentUser`: the installer writes to the folder of the user and needs no administrator rights.

More rules:

- The watchdog is the same `.exe`. The installer cannot replace a file that runs. So the core ends the watchdog and waits for its end before the install (section 7.2, step 4).
- `RunEvent::Exit` does not come. The core is already stopped at that time. The core flushes the log file before `install`.
- When `ShellExecuteW` fails, `install` returns the error, and the app starts again in the old version (section 7.3).
- Not tested: SmartScreen and Smart App Control for the downloaded installer, and if the new app gets the environment of the old one.

### 6.3 AppImage

Not tested: no run on Linux.

The plugin moves the old file to a temporary folder and writes the new file at the path of `$APPIMAGE`.

`AppHandle::restart` is not correct for an AppImage: the new process would get the variables of the old image and the open descriptors of its runtime (`docs/design-m4.md`, section 11.5). The old image would then stay mounted for the whole run of the new app. So the app starts the file itself: `platform::start_app_image(path)` uses `environment_for_programs()` and sets close-on-exec on each descriptor from 3 up. The handler of `RunEvent::Exit` calls it as its last step. As built by U3: the path must be absolute; the process gets only the variables of `environment_for_programs()`, the start folder of `own_package_start_dir()`, no standard stream, and a new session (`setsid`); Linux marks the descriptors with one `close_range(CLOSE_RANGE_CLOEXEC)` call, else (and on macOS) one `fcntl` for each number up to the soft limit of open files (at most 2^20). A thread of the core waits for the process, so a core that still runs leaves no zombie.

If the computer stops while the plugin writes the file, the AppImage can be damaged. The old file is then in a `tauri_current_app…` folder. The user downloads the AppImage again. The data is not affected.

### 6.4 The process that starts the app again

One process must outlive the core: the one that starts the new version.

| System | Process | Who starts it |
| --- | --- | --- |
| macOS | `/usr/bin/open -n -g <bundle>` | Tauri (`request_restart`) |
| Windows, success | The installer, which then starts the app | The plugin (`ShellExecuteW`) |
| Windows, failed install | The `.exe` of the app | Tauri (`request_restart`) |
| AppImage | The new file | `platform::start_app_image` |

This is against two rules of `AGENTS.md`: "Child processes die with the core" and "Each child process starts and stops through `process/`". **The owner approved this exception on 29 December 2026 (D9).** It is narrow: only the restart process of the updater. The rules of the exception:

- The process starts only after `Core::shutdown` and after the end of the watchdog (section 7.2).
- It has no `child_processes` row, no watchdog entry and no `AICHATROOMS_CHILD_MARKER`. The watchdog has already ended, and the startup sweep of the new version acts only on recorded rows, so neither stops it.
- It gets no variable of the package of the app, by the rule of PRD 5, "Linux". On macOS and Windows the environment of the app has no such variable.
- Only the four starts of the table above are permitted. Where the app starts the process itself, the code is in `process/platform*`.

U5 tests it: after a fake install, `child_processes` has no row for the restart process, and a startup sweep leaves a stand-in process alive.

### 6.5 The fixed macOS certificate (D10)

One self-made code-signing certificate signs the app of each macOS release, in place of the ad-hoc signature. The designated requirement then stays the same from version to version (section 2.5). macOS keeps the keychain access of the app (section 2.5) and its folder permissions (owner step S5, section 2.6).

- **The certificate:** RSA, made one time by the owner, valid for 20 years, extended key usage `codeSigning`. Its common name is "AI Chatrooms Release Signing". A new certificate gives a new requirement, so the owner keeps the same one. It is not trusted by macOS, and the owner adds no trust to it.
- **The key** is a second secret of the environment `release-signing` (`MACOS_CERT_P12`, base64, and `MACOS_CERT_PASSWORD`). It has the same rules as the update signing key (section 10.2). The reason: with this key a person can make a program that macOS takes for AI Chatrooms, with its folder permissions and its keychain items.
- **The job** `macos_sign` (section 10.2) signs the app on a macOS runner. The build job stays without a secret.
- **Owner step S6 is done** (section 13): the environment has the two secrets, and the commit has `src-tauri/macos-release-cert.pem`. So a release from a tag signs the app with the certificate. The first runs from a tag, the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2` (1 January 2027), did so (section 10.2, "Checked by the first runs from a tag"). With only one of the two, the job `macos_sign` fails (section 10.2, "As built (U10)"). Before S6, a release kept the ad-hoc signature, and the workflow said so in a warning.
- **The first version:** best `v0.2.0`, because each user installs it by hand. Each later change between ad-hoc and the certificate costs one more round of questions.
- **What it does not do:** Gatekeeper still blocks the first start of a downloaded copy. The app is not notarized. The certificate gives no protection against a changed package: the update signature does that.

## 7. The state machine

| # | State | Input | Next state |
| --- | --- | --- | --- |
| 1 | `Idle` | Schedule or `check_for_update` | `Checking` |
| 2 | `Checking` | Answer or failure | `Idle`, with or without an offer |
| 3 | `Idle` with an offer | `start_update` | `Downloading` |
| 4 | `Downloading` | Failure, a bad signature, or the switch goes off | `Idle` with `error`. The core did not change |
| 5 | `Downloading` | `cancel_update` | `Idle` |
| 6 | `Downloading` | Done. The place is not good any more | `Idle` with the new action and its reason |
| 7 | `Downloading` | Done | `Confirm`, with the agents that work now (the list can be empty). U5: a failed read of the list keeps `Downloading`, and the service asks again each 2 s; an unknown list never shows as "no agent works". Issue #585: after `LIST_READ_TRIES` (5) failed reads, `Idle` with the error `LIST_UNKNOWN_TEXT` ("The app could not read which agents work now."), the package dropped and the offer kept; the dialog shows the row Error with **Try again**. The log has one warning for the first failed read and one for the end, and the reads between them only at debug level. A stopped hub gives `Idle` with its error at once |
| 8 | `Confirm` | `confirm_update(now)` | Hold on, then `Installing` |
| 9 | `Confirm` | `confirm_update(when_idle)` (refused when remote access is on, section 7.6) | Hold on, then `Waiting`. `Installing` at once when no agent works |
| 10 | `Downloading`, `Confirm`, `Waiting` | `cancel_update` | Hold off, then `Idle` and its event. The package is dropped. While the hold goes off (at most 5 s), the phase stays, and the service refuses each other command |
| 11 | `Waiting` | The answer of the hub is empty | Remote access off: `Installing`. Remote access on: hold off, then `Confirm` with an empty list (section 7.6) |
| 12 | `Waiting` | `confirm_update(now)` | `Installing` |
| 13 | `Installing` | Success | The app starts again in the new version |
| 14 | `Installing` | Failure | The app starts again in the old version and shows the error. Not for `PreviousAppNotRestored` (section 7.2) |

The app never restarts with no click after the download. A text in the composer or an open dialog would be lost.

Only one step runs at a time: one lock holds the state and the package. Each step runs in a task, and a second task waits for its end. When a step panics, the second task removes the hold and sets `Idle` with an error.

`Waiting` asks the hub for the list each 2 s (`SetUpdateHold { on: true }` again; it changes nothing the second time). `Waiting` has no time limit: a permission request can wait for the user. The UI names the agents that still work and what they wait for.

`Confirm` also reads the list again each 2 s (U5, review of PR #579), with no change of the hold (`SetUpdateHold { on: false }` while the hold is off; it changes nothing). The dialog can stay open for hours, and an agent can start work in that time: the dialog then offers "Restart when they finish" (owner decision D2). A failed read keeps the last list.

### 7.1 The hold on new work

A new flag in the hub, in memory only. The hub handles its commands one after the other, so the answer and the flag agree.

```rust
// hub/mod.rs
HubCommand::SetUpdateHold { on: bool, reply: Reply<Vec<WorkingMember>> }
// model/enums.rs
HoldReason::AppUpdate    // "app_update"
// state.rs: one value; Tauri state of the app (lib.rs), next to CoreState
pub struct UpdateHold(Arc<AtomicBool>);   // Clone, Default; is_on(), set(on)
// hub/mod.rs (U4): the error of each refusal, kind `invalid` for the UI
HubError::AppUpdating    // its text is UPDATE_HOLD_TEXT
pub const UPDATE_HOLD_TEXT: &str = "The app is about to update. Try again after the restart.";
// hub/guardrails.rs (U4)
ClaimFacts { /* ... */ pub update_hold: bool }
// hub/actor.rs, exported by hub/mod.rs (U4): the facts of one start of the hub
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HubStart { pub after_update: bool }
pub fn spawn_hub_with_start(writer: HubWriter, store: Store, link: Arc<dyn SupervisorLink>,
    events: Arc<dyn EventSink>, options: HubOptions, start: HubStart) -> (HubHandle, JoinHandle<()>);
// spawn_hub_with(...) is spawn_hub_with_start(..., HubStart::default())
```

U4 keeps the hold in `hub/hold.rs`: the flag `Hub::update_hold`, the parked gate items `Hub::parked` (below), and `Hub::wake_after_hold`. A new hub task starts with none of them, so a restart, also a crash, ends the hold.

Who refuses which path of the table below:

- **The commands that read `State<'_, UpdateHold>`:** `compact_member` and `restart_member` (`commands/context.rs`), `edit_member`, `retry_member`, `start_fresh` and `set_moderator` (`commands/members.rs`). U4 added `start_fresh`: it starts a new session, as `retry_member` does. Each one reads the flag before it waits for the core, and answers `invalid` with the text of `HubError::AppUpdating`. U4 owns these two files. Each test app that calls them manages an `UpdateHold`, as `lib.rs` does (`tests/ipc.rs` and `tests/agent_view.rs` do it since U1). The check is in the Tauri command wrappers (`refuse_during_update` in `commands/context.rs`), not in the bodies `commands::<name>_with(&Core, …)`: `Core` does not hold the flag. So each other caller of these six bodies must read `UpdateHold` first and refuse with the same text. The phone bridge (`docs/design-phone.md`, section 4.2, issue 2.1) is such a caller: all six commands are `Phone` commands in `remote/src/surface.rs`.
- **The hub, by its own flag** (`HubError::AppUpdating`, before each other check of the command; for the moderator tools after the checks of the caller, so a caller that is not the active moderator still gets `NotModerator` or `SessionReplaced`): Start room (`create_room` in `hub/actor.rs`), Resume room and Reopen room (it starts the agents of the room, as Start room does; `set_room_state` in `hub/lifecycle.rs`) and Add agent (`add_member` in `hub/lifecycle.rs`), whatever command sends them (`create_room`, `set_room_state` and `add_member`, in `commands/rooms.rs` and `commands/lifecycle.rs`, which do not change), and the moderator tools `compact` and `restart`: they go through `HubCommand::ModeratorControl`, so `bus_mcp` needs no `UpdateHold`.

The service sets `UpdateHold` before it sends `SetUpdateHold { on: true }`, and clears it after `SetUpdateHold { on: false }`.

**The claims.**

- `ClaimDeliveries` answers `Held(AppUpdate)` for a member with a `pending` delivery. `ClaimUrgent` answers `Nothing`. The rule is the first one of `guardrails::claim_gate` after "no pending delivery" and "a closed room" (a closed room still answers `Nothing`), so that the hold does not pause a room for its budget. The held claim writes no room event and counts no turn. The urgent delivery stays `pending`; after "off" a normal turn delivers it one time.
- The supervisor then sets the member status `held` with the reason `app_update`, and the hub writes it to `members.status_json`, as for each other hold reason. **So the hold writes the status of the members that it holds.** It writes no message, no delivery and no room.
- At the next start, `recover` gives such a member its start status. A stored `app_update` reason never stays after a restart. U4 tests it.

**The answer** is each active agent, also the moderator, that has an `in_turn` delivery or the state `starting`, `running`, `needs_approval` or `compacting`. The `in_turn` rows find a turn that the hub gave out and whose `running` status the supervisor did not write yet. `guardrails::is_quiet` uses the same states. U4: a closed room is not in the answer (it has no actor, and the install waits for the end of the core in any case). The cost of one answer is one read of the rooms, and two reads (the roster and the `in_turn` recipients) for each room that is not closed.

**Work that starts with no claim.**

| Path | During the hold |
| --- | --- |
| The commands `compact_member`, `restart_member`, `edit_member`, `retry_member` and `start_fresh` | Refused: "The app is about to update. Try again after the restart." |
| Start room, Resume room, Reopen room, Add agent, Replace moderator | Refused with the same text |
| The moderator tools `compact` and `restart` | Refused with a tool error of the same text |
| `stop_turn` (command and moderator tool), `read_turns`, approvals, Pause | Permitted: they stop work or read |
| The room switch "Full auto for every agent" (`set_room_full_auto`, #500) | Permitted: it starts no turn. The new preset applies as an Edit at the next step to `idle`; when the CLI needs a new process, `reload` writes `starting` first, so `Waiting` waits for it. Switching it off lowers the permissions of the agents, and the hold must not block that. `edit_member` is refused although it uses the same apply step, because it can also change the model, the effort and the prompt of one agent, which the user can do after the restart |
| An automatic compaction or an automatic restart with handoff after a turn | Permitted. It ends the work of that turn. The member shows `compacting`, and `Waiting` waits for it. "Restart now" stops it, and it comes again after the restart, as after a quit |

A command that read `UpdateHold` just before it was set can still start its work. The member then shows a working state, and `Waiting` waits for it as for the automatic paths.

**The time limit of the gate.** While the hold is on, the hub does not escalate a gate item at its time limit (`docs/design-m5.md`, section 4.3): the moderator is held, not slow. At "off", each gate item whose limit passed gets a new limit that starts at "off". U4 tests it. U4: the timer step moves a due item of a room that is not closed and has an active moderator to `Hub::parked`, with the timeout of the room. A decision, a new moderator, a Close, a Delete room and a new timeout drop the parked items that they concern, as they drop deadlines. A room with no moderator (a room of an earlier version) sends its items to the human at once, also during the hold: no agent works for that.

**The first start after an update** (review of PR #545, P2-1). In the normal path "off" never comes: `Waiting` goes on to `Installing`, and the app starts again. At a start the hub arms each deadline from the store (`arm_deadlines`, `wait_deadline`), so an item that waited longer than the timeout during the hold would go to the human at the first timer step. So the start of the hub has one input, `HubStart::after_update` (default `false`). When it is `true`, each gate item of a room that is not closed and has an active moderator, whose deadline passed, gets the deadline "start plus the timeout of the room" in place of the escalation at once. An item whose deadline did not pass keeps it. A room with no moderator still escalates at once. Only the hub memory changes: the store writes nothing at the start for it, and an escalation still comes only from the timer step (one transaction, `docs/design-m5.md`, section 4.3). `HubWriter::recover` does not change. U5 sets the input from its own record of the update (`update.json`, section 7.4): `true` only at the first start after an install of this app, also when that start follows a failed install. A normal start, a crash and a start after a quit keep `false`: then a limit that passed while the app did not run escalates at once, as before.

**Off:** the hub wakes each active agent of each room that is not closed. U4: also of a paused room, so that a member whose stored hold is `app_update` claims again and shows its real reason. A second "on" or "off" changes nothing and answers the list again. "Off" clears the flag first; when the read for the wakes fails, the answer is the error, and the next "off" sends the wakes.

Messages, gate decisions and approvals work on. A post is stored, and its delivery stays `pending`. After a restart the hold is gone.

### 7.2 The install

After `Installing` starts, the user cannot cancel.

1. Check the place again (section 6). Not good: hold off, `Idle`, with the reason.
2. Write `update.json` with `step: "installing"`. A failure: hold off, `Idle` with the error.
3. Stop remote access with the reason "update" (`RemoteService` of the phone design, at most 500 ms; phone design 7.3 and 13.1). Each phone gets the close code `Stopping` with the reason "update" and shows "The app on the computer restarts for an update.". Then run `Core::shutdown` (at most 5 s).
4. End the watchdog (`ProcessManager::end_watchdog`): close its pipe and wait for its exit, at most 3 s. At the end of its input the watchdog stops each recorded child that still lives (`process/watchdog.rs`, `stop_open`). Then read the process list: when a recorded child still lives, write `step: "failed"` with the error and restart in the old version.
5. Run `UpdateSource::install` in a blocking task.
6. Success: write `step: "installed"` and restart.
7. Failure: write `step: "failed"` with the error and restart. The files of the old version are still there.

The limit of `docs/design.md`, section 4.5 (#454) applies: a tool command in a new session in its first 2 s can have no record. Steps 3 and 4 then do not stop it.

**What happens to a turn that runs at step 3.** The rules of a normal quit apply (`docs/design.md`, section 4.4):

- The reply in progress is lost. No message is lost.
- The deliveries of the turn go back to `pending`, with no counted attempt. After the restart the agent gets them again in its session.
- Changes in the worktree stay. The agent can thus do a part of the work two times.
- An open permission request closes. The agent asks again.

**No exit during the install** (U5, review of PR #579). While the phase is `Installing`, the app holds back an exit that it did not ask for: `RunEvent::ExitRequested` gets `prevent_exit`, and a close of the main window gets `prevent_close` (`lib.rs`, `UpdateService::holds_exit`). An AppImage moves its old file away before it writes the new one, so an exit in that time (the close button, a quit from the menu, a signal) could leave no file at the place of the app. The restart of the service (`request_restart`, or `exit(0)` of the AppImage path) is never held back, and the hold ends after `Timing::install_exit_limit` (2 minutes), so that an install that does not end does not keep the app open for ever. A signal still ends the app after the limit of the signal thread (`docs/design.md`, section 4.5), and a stop of the computer is not held back (section 6.3). U8 tests the real install and a quit during it on each system. A user quits with the Quit menu item or a quit Apple event on macOS, and with a close of the window on Linux. A process gets `SIGTERM` from `kill`, a logout or a stop of the system. On macOS and Linux the script sends `SIGTERM`, so it tests only the signal path of the hold: the signal thread asks for an exit, and the hold of `ExitRequested` holds it back. On Windows it sends the close request to the windows of the process (`taskkill` with no `/F`). The script sends the request at the line "the core stops for the install". On macOS and Linux the log proves the hold, in this order: the signal line, then "the app installs an update; the exit waits for the end of the install", then "the update is installed", then the restart (runs 52837299929 to 52847056712). A known margin: a signal still ends the app `GRACEFUL_EXIT_LIMIT` (7 s, `process/manager.rs`) after it comes, also during an install. That is the limit of the product, not of the test, and U8 does not change it. In the debug builds of U8 (runs 52837299929 to 52860770016) the install used 2.8 to 3.8 s of it on macOS and 1.35 to 2.7 s on Linux; the script prints this time in each run. On a Mac about two times slower, a signal during the install can end the app before the install ends. The gap on Windows (review of PR #603, 30 December 2026; the owner did not decide it yet): the plugin starts the installer and ends the app with `exit(0)` a few milliseconds after that line (section 6.2). U8 sends the close request to the process while it runs, and checks that the install and the restart are whole. But the hold of a window close (`prevent_close`) writes no log line, so U8 cannot prove that the app held the close back, and when the request comes too late U8 reports "not tested". A close of the progress window of the installer is a cancel of the installer, not an exit of the app, and no test covers it.

**The one failure with no restart.** `Error::PreviousAppNotRestored` (macOS): the plugin could neither install the new app nor put the old one back. A restart would find no app. The window stays open in the state `Broken` and shows the path of the old app and the release page.

### 7.3 The restart

- macOS: `AppHandle::request_restart`. AppImage: section 6.3. Windows: the installer starts the app. Windows after a failed install: `request_restart`. Section 6.4 has the rules of these processes.
- `Core::shutdown` releases the lock of the data directory before the new process starts. When a step of the shutdown was late, the old process holds the lock until its end. So a start that finds `update.json` with `installing` or `installed` tries the lock again for at most 15 s before it shows "another copy".
- After an update the main window comes to the front one time, because macOS opens it behind other windows.
- The rooms go on by themselves, as after each start.

### 7.4 `update.json`

A file in the data directory, mode 0600, written with a rename. The new version must read it before it opens the database.

```json
{ "from": "0.2.0", "to": "0.3.0", "step": "installing", "error": null, "at": 1798561091280, "seen": false }
```

The key `seen` (U5) is `false` when the install writes the file. The first start after the install sets it to `true` under the lock and before it opens the database, and gives the hub `HubStart { after_update: true }` (section 7.1). A later start that finds the file (the first start did not complete) gives the result to the UI again, but starts the hub with `after_update: false`. A file with no `seen` key counts as `false`. A start that finds `installing` or `installed` waits up to 15 s for the lock (section 7.3, `instance::claim_with_wait`).

At a start:

| Version that starts | Result for the UI |
| --- | --- |
| `to` | `Updated` |
| `from`, `step: "failed"` | `Failed`, with the error |
| `from`, another step | `Failed`: "The update was not installed." (for example when the user closed the Windows installer) |
| Another version | None |

The core deletes the file when the start is complete, and keeps the result in memory until the user closes it. A file that cannot be read is deleted, with a warning, only by the copy that holds the lock (U5).

### 7.5 When the new version does not start

The app does not go back by itself. The documentation site (`site/`) gives the steps: quit the app, install the earlier release, and put the database copy back (section 8.4). The next release can repair the fault only for a user who installs it by hand.

A newer version can write stored values that an earlier version does not know, also with no migration: an enum text, a JSON key. `HoldReason::AppUpdate` in `members.status_json` is one. So the copy comes at each change of the version, not only before a migration (section 8.1).

### 7.6 Remote access

A restart can bring a macOS question at the computer: a folder permission, or the question for the password before the new version reads the key of remote access when the app has the ad-hoc signature (phone design 9.5). While nobody answers it, the phone cannot connect. So the updater never restarts the app with nobody at the computer when remote access is on:

- The updater reads the state of `RemoteService` (phone design 4.1 and 9.1). Remote access is on when the state is `RemoteState::On` or `RemoteState::Starting`.
- When remote access is on, `confirm_update(when_idle)` is refused, and the dialog has no button "Restart when they finish" (section 9.2). When remote access goes on during `Waiting`, the end of the work gives `Confirm`, not `Installing` (row 11). This is stricter than the phone design needs: it asks only for the text of section 9.2, which "matters most for 'Restart when they finish'".
- Only a click in the window of the computer starts `Installing`. A phone cannot call an update command: the bridge refuses it (section 4.2).
- The phone does not get `update://changed`. It learns of the restart from the stop of remote access with the reason "update" before the shutdown (section 7.2, step 3; phone design 7.3). Phone issue 2.1 builds the close with this reason. Issue U5 builds the call in the install.
- **The owner of the connection: issue #604.** PR #600 (phone issue 2.1) gave the update service the real handle `remote::RemoteAccess`, so the refusal of `confirm_update(when_idle)` and the stop for the update read the real state (on or starting), and the stop never waits for the lock of the changes and has its own limit. Issue #604 removed the stand-in `NoRemoteAccess` (`lib.rs::UpdateWiring` manages the one handle and gives it to the update service; a test runs the same wiring with the mock runtime of Tauri and attaches a real remote service), added the ad-hoc fact to `UpdateStatus` (section 4.1), the state `unknown` of the dialog (section 9.2), and the core tests of each row with the real handle and the real remote service on 127.0.0.1 (section 12.1).
- `Installing` with remote access on is still possible: the person at the computer clicks "Restart now". The dialog says what the phone will see.

## 8. The database copy

A migration goes one way: an older version refuses the database (`VersionMissing`). A stored value that the older version does not know can also stop it (section 7.5).

### 8.1 When

**The new version makes the copy at its start, before its first migration.** This also covers an update by hand (DMG, `.deb`).

The core writes the key `app.lastStartedVersion` to `app_meta` when a start is complete (`core://ready`): `launch` in `state.rs` calls `Store::complete_start` before `CoreState::set_ready` and the event. The value is plain text, the version of the binary (`store::APP_VERSION`, from `CARGO_PKG_VERSION`; Tauri takes the version of the app from the same field). In the same SQL statement, the core writes the key `app.completeStartId`: a new random value of 128 bits (32 hex digits, from the random source of the system) at each complete start. `v0.1.0` writes neither key. `Store::open` reads both before the migrator. A copy is needed when the database exists and one of these is true:

- the binary has a migration that the database does not have;
- `app.lastStartedVersion` is not the version of the binary, or it is missing (each start after `v0.1.0`).

A new database gets no copy. A database with no applied migration counts as new.

**A database that the migrator refuses gets no copy.** The rules of the migrator (sqlx 0.9): an applied migration that the binary does not have (a newer version of the app), an applied migration with another checksum, or a failed migration row. Then the store makes no copy, deletes nothing in `backups/` and writes nothing: the migrator stops the start with its error, as before.

**Only one start at a time.** `Core::start_with` takes the single-instance lock of the data directory (`instance.rs`) before `Store::open`. A second copy of the app stops at the lock, or brings the window of the first copy to the front. So only one process reads the need and makes the copy. `Store::open` itself takes no lock: a test that opens one database two times at once can make two copies with two names. Nothing is lost then.

**A copy belongs to its target version**, the version of the binary that made it. When a copy for the same target exists, the start compares the newest one with the database (`copy::holds_the_state`). It makes no second copy when the copy holds the state of the last complete start:

- both have `app.completeStartId`, with the same value: no complete start came after the copy, and only starts that did not complete changed the database; or
- neither has `app.completeStartId` (the last complete start was by `v0.1.0`), and the database has each migration of the copy and more: a start that did not complete applied them, and `v0.1.0` cannot open such a database, so it did not run after the copy.

Else the start makes a second copy for the same target. This is the case when the old version ran again after a failed start: the user went back by hand, with no migration to undo, and then installs the same new version again. The second copy has the rows that the old version wrote in between, and the keep rule of section 8.3 deletes the first copy at the next complete start. Its name time is at least one second after the name time of the first copy, also when the clock moved back. A copy that cannot be read, or that has no migration, also gives a second copy.

The random value is the exact signal: it changes at each complete start of a version with this code, and at no other time. Two complete starts give the same value only with a chance of 2^-128. A count would not be exact: after a restore by hand of the older of two copies, the count of the database can become equal to the count of the newer copy again. `v0.1.0` changes nothing that the app can compare exactly before the copy (`PRAGMA data_version` is not stable across connections, and the highest `seq` or the count of rows is not exact). So with a database of `v0.1.0` and the same migrations as the copy, the app makes the new copy, and then compares it with the newest copy for the target, byte for byte, before the rename (section 8.2, step 3). When they are equal, `v0.1.0` did not change the database: the app deletes the new partial file and keeps the old copy. When a byte differs, both copies stay. `VACUUM INTO` writes the same bytes for the same content (the tests show it). Where it does not, the copies differ and both stay: that costs disk space and deletes no state.

Example: a release with two migrations. Start 1 makes the copy, migration 1 passes, and migration 2 fails. Start 2 finds the copy for this target with the same value (or, after `v0.1.0`, with fewer migrations than the database), keeps it, and runs the migrations again. The copy still holds the state before migration 1.

### 8.2 How

1. Make the folder `<data directory>/backups/` (mode 0700) and an empty file `before-<target version>-<UTC time>.db.partial` (mode 0600), both with the private functions of `platform` (on Windows: the private access control list from the creation). A link or a file at the place of `backups/` fails the copy; the file is made with "create new" and refuses a link.
2. `VACUUM INTO` this file, on the write connection. It includes the WAL file and leaves out the free pages. SQLite permits an empty target file. It does not change the database.
3. `PRAGMA quick_check` on the copy, and a check that the copy has the last applied migration of the database, on a read-only `immutable` connection (no lock, and no `-wal` or `-shm` file of the copy). When a copy for the same target exists (section 8.1), compare the partial file with the newest one: the size first, then the bytes in blocks of 64 KiB (no file in memory as a whole). When they are equal, delete the partial file and its side files, and keep the old copy. Each handle of the compare is closed before the delete, so Windows can delete the file. When the delete fails (for example a virus scanner holds the new file on Windows), the start goes on with a warning in the log: a good copy for the target exists, and the next copy or the next complete start deletes the partial file. A compare that fails keeps both. Else sync the file, rename it to its name without `.partial`, and sync the folder (Windows cannot open a folder as a file: there NTFS keeps the rename in its journal).
4. Delete each partial file of an earlier start. A complete start deletes them too (section 8.3).

A partial file is a file with the name form `before-<version>-<time>.db.partial`, or that name with `-journal`, `-wal` or `-shm` after it. `VACUUM INTO` makes the side file `<partial>-journal` while it writes, and a crash, a kill or a full disk can leave it. The failure path, the next copy, the complete start, "Delete" and Delete room delete each partial file.

The name: `before-<version>-<YYYYMMDDTHHMMSSZ>.db`, with the time of the store clock in whole seconds, for example `before-0.2.0-rc.1-20261229T101530Z.db`. A version must have only ASCII letters, digits, `.`, `+` and `-` (at most 64 characters), else the copy fails. The list reads the version and the time back from the name.

A file with the name form of a copy (no `.partial`) is thus always a complete and checked copy. A crash, a kill or a full disk in the middle leaves only partial files. The list ignores them, and the next copy or the next complete start deletes them. The database is never changed by a copy. When a step fails, the store deletes the partial files, closes the write connection and runs no migration.

The code never follows a link at `backups/` or at a file in it, and it lists and deletes only regular files with the name form of a copy or of a partial copy. No command takes a name or a path from the UI. No log line holds a row of the copy.

A test on this Mac: a WAL file of 303 MB with 100 MB of deleted rows gave a copy of 201 MB in 0.2 s, with mode 0600.

### 8.3 Size, failure and removal

- **Size:** at most the size of the database for each copy. Usually one copy exists. More exist only after starts that did not complete, or when the user deleted the way back (below).
- **Free space:** the copy needs at most the size of the database file and its WAL file in the folder of the data directory, and a small `-journal` side file while `VACUUM INTO` writes. The app does not measure the free space before the copy: no portable function gives it. It uses the error of the system (`StorageFull`, or `SQLITE_FULL` from SQLite).
- **Time:** the copy makes the start longer. The review of PR #543 measured on a Mac about 1.5 s for `VACUUM INTO` and 0.25 s for `quick_check` with a database of 318 MB: about 5 s for each GB. The copy has no time limit: it waits for the local disk, not for something outside the core. The window shows "Starting the core…" in this time. Only a start that needs a copy (section 8.1) pays it.
- **Failure** (for example a full disk): the app deletes the partial file, runs no migration and shows a startup error: "The app needs a copy of your database before it updates it, and there is not enough space. It needs about N MB in <folder>. Your data did not change." N is the size of the database file and its WAL file, rounded up to MB. The folder shows the home folder as `~`. Each other failure (for example a folder that the app cannot write, or a link at `backups/`) gives: "The app needs a copy of your database before it updates it, and the copy failed: <kind>. It needs about N MB in <folder>. Your data did not change." The kind holds no path and no room text: an error of the system gives its kind (for example "permission denied"), a SQLite error gives its result code and a fixed text (for example "SQLite error 11 (the file is damaged)"), and a link or a file at `backups/` gives "the folder "backups" in the data folder is a link or a file; move it away, then start the app again". The user makes space and starts the app again. The earlier version can still open the database.
- **Removal:** only after a complete start (`core://ready`). `Store::complete_start` reads `app.lastStartedVersion` before it writes the new value: the old value is the version of the last complete start before this one (none for `v0.1.0`). The **base** of a copy is the value of `app.lastStartedVersion` in the copy itself: the version of the last complete start before the copy was made. Then three rules apply, in this order:
  1. Each partial file goes.
  2. Each copy made 30 days ago or earlier goes.
  3. Only at the first complete start after a change of the version (the old value is not the version of the binary): the app chooses the **way back**, the copy with the state of the last complete start, by its content (`copy::way_back`). When it finds one, each other copy goes. Else no other copy goes.

  **How the app chooses the way back.** The candidates are the copies whose base is the old value. Each candidate holds the state of the last complete start: after it, a start that did not complete only adds migration rows (sqlx runs each migration in a transaction, and a migration with `-- no-transaction` manages its own; see `store/mod.rs`), and the old version cannot open a database with a migration that it does not have. So the app reads the set of applied migrations of each candidate (one indexed read on the same `immutable` connection as the base). The way back has the smallest set, and that set must be in the set of each candidate. Of the candidates with exactly that set, the newest name time wins (then the later name).

  - **The set, not the last version.** Migrations can merge out of timestamp order (section "Parallel work" of `AGENTS.md`). A start that did not complete can thus add a migration with a lower version than the last one, and the partly migrated copy has the same last version as the way back. The count or the set of the applied rows shows the difference. The app compares the sets.
  - **The newest of the same set.** Copies with the same set and the same base differ only in the rows that the old version (or a start that did not complete) wrote between them. The old version can run again between two failed starts of new versions: the user goes back by hand, with no migration to undo. When the second start is another new version, its copy has those rows. When it is the same new version, the start makes a second copy for that target (section 8.1), and that copy has those rows. The newest copy is thus the one with those rows.
  - **A clock that moved back** can make the app choose an older copy of the same set: that copy opens with the old version, but it can lack the rows written between the two copies. It can never make the app choose a partly migrated copy, because the set decides that, not the time. Two copies for the same target cannot have this fault: the second one gets the later name time (section 8.1). A clock that is 30 or more days ahead at a complete start deletes each copy by rule 2, also the way back.
  - **No copy goes by rule 3** when the base or the set of any copy cannot be read (for example a damaged copy, or a sharing violation on Windows), when a copy has no migration (the app never makes one: only a file that somebody put in `backups/` by hand), when no copy has the old value as its base (the user deleted it, or it expired), or when no candidate set is in the set of each other candidate (only after a restore by hand). A copy is never deleted on a guess. Rule 2 still deletes each copy after 30 days.

  So the app keeps the copy with the state of the last complete start until a later complete start makes it old. A start that never became complete never causes the delete of the only copy that the last working version can open.

  **The cases** (tests in `store/copy.rs`):

  - `a_start_that_never_completed_does_not_delete_the_way_back` (the case of the first review of PR #543): `0.1.0` starts completely. `0.2.0` makes copy A (base `0.1.0`) and fails after migration 1 of 2. `0.2.1` makes copy B (base `0.1.0` too, because `0.2.0` never wrote the key, but with migration 1 of `0.2.0` in it) and starts completely. A has the smaller set: B goes, A stays, and A opens with `0.1.0`. A later complete start of `0.2.1` changes nothing. The next version makes a copy with base `0.2.1`, and its first complete start deletes A.
  - `a_version_that_ran_again_keeps_its_newer_copy` (the case of the second review): `0.2.0` runs. `0.3.0` makes copy A and its start does not complete, with no migration. The user goes back to `0.2.0`, which writes new rows and starts completely. `0.3.1` makes copy B with those rows. A and B have the same set, so B, the newer one, stays.
  - `a_clock_that_moved_back_does_not_choose_a_partly_migrated_copy`: the first case, with copy B made one hour before copy A by the clock. A stays.
  - `a_downgrade_then_the_upgrade_again_keeps_the_new_rows`: `0.2.0` migrates. The user moves its copy back (section 8.4) and runs `0.1.0`, which writes new rows. `0.2.0` again makes a copy with those rows and keeps it.
  - `two_failed_versions_in_a_row_keep_the_first_copy`: two failed versions with a migration below the last version of `0.1.0`, then a fixed version. Each of the three copies has the same last version. Only the first copy has the smallest set, and it stays.
  - `the_same_version_again_after_going_back_makes_a_new_copy` (the case of the third review): `0.2.0` runs; `0.3.0` makes copy A and its start does not complete; the user goes back to `0.2.0`, which writes new rows; the same `0.3.0` again makes a second copy with those rows, and its complete start deletes A. `after_v0_1_0_the_same_version_again_makes_a_new_copy` is the same case after `v0.1.0`, and `after_v0_1_0_a_partly_migrated_database_gets_no_second_copy` the example of section 8.1 after `v0.1.0`.
  - `failed_starts_after_v0_1_0_with_no_change_add_no_copy` (the fourth review): after `v0.1.0`, five failed starts of `0.2.0` leave one copy; after a change by `v0.1.0`, a second copy stays. `repeated_failed_starts_after_two_copies_add_no_copy`: the compare is with the newest copy for the target. `a_value_on_one_side_only_gives_a_new_copy` and `a_restore_of_an_older_copy_then_a_complete_start_gives_a_new_copy`: the random value after a restore by hand.
  - `the_upgrade_path_from_v0_1_0`: `v0.1.0`, then `0.2.0` with a migration, then `0.3.0`. The copy of `v0.1.0` has no base, so it is not a candidate at `0.3.0`, and the copy with the data of `0.2.0` stays.
  - `an_unreadable_copy_stops_the_keep_rule`, `a_copy_with_no_migration_stops_the_keep_rule`, `with_no_way_back_no_other_copy_goes` (two copies stay) and `copies_with_no_common_state_all_stay`: no copy goes by rule 3.

  **The cost in disk space:** one more database (the way back) for at most 30 days after it was made. Until a new version starts completely: one more database for each failed start of a new target version; no more database for a failed start of a target that has a copy, except one more database for each cycle of a failed start of the new version and a complete start of the old version in between (after `v0.1.0`: each cycle in which `v0.1.0` changed the database). A complete start of the old version deletes none of them (rule 3 runs only after a change of the version). They go at the first complete start of a new version, which leaves one copy unless the keep rule cannot choose, or by rule 2 at a complete start 30 days after each was made. When no copy can be chosen as the way back, the other copies stay until they are 30 days old. The way back can be older than the copy of the running version, so it can be smaller or larger. The rule never deletes a copy too early: it deletes a copy only when a copy with the state of the last complete start stays.
- **Delete:** "Delete" in the settings group "Data" (`delete_database_copies`). It asks first, with the focus on Cancel. The group lists each copy with the update that it came before and the version that opens it (its base, issue #574): "Before the update to 0.2.1, made Dec 29, 2026 (4.0 MB). Version 0.2.0 opens this copy." With no base (a copy of a database of `v0.1.0`, a copy that cannot be read, or a copy from an older core with no such field) the row has no second sentence: a damaged copy opens with no version (review of PR #580, P3-4 and P3-5). The base is exact for the way back. The UI lists the copies only after a complete start, and rule 3 runs before `core://ready`, so when rule 3 chooses the way back each row is true, unless the way back expired (rule 2) or the user deleted it by hand first. Then rule 3 can choose a copy that a start that did not complete made, and the row of that copy names a version that cannot open it. A copy that a start that did not complete made (copy B in the first case below) can also hold a migration of a newer version; rule 3 deletes such a copy at the next complete start when the app can choose the way back.
- **A list that fails** (for example a link at `backups/`): `get_data_info` keeps the paths and the size of the database, and gives the text of the error in `copies_error` (no path), with an empty `copies`. The group shows "The database copies could not be read: <text>", and no "Delete…" button. "Show in file manager" and Export room stay usable.
- **Delete room** deletes each copy first, then asks the hub to delete the room. The copy holds the text of the room, and the app promises that the text of a deleted room does not stay (`docs/design-m4.md`, section 8.3). The order keeps that promise after a crash between the two steps. The confirmation says it. When a copy cannot be deleted, the delete stops before any other step with `io`: "the database copies could not be deleted, so the room was not deleted: <text>", with the same text with no path as above.

### 8.4 Going back

Only by hand, with the steps of `site/install.md`, "When the new version does not work": quit the app; make a duplicate of the data directory; check that `backups/` holds a copy (else stop: there is no way back); move `ai-chatrooms.db` with its `-wal` and `-shm` files out of the data directory; move the copy to the place of `ai-chatrooms.db`; then install the earlier version and start it. The messages after the update are not in the copy.

Move the copy, do not duplicate it, so that `backups/` does not keep a second, older file of the same data. While the earlier version runs, the keep rules of section 8.3 delete such a file only 30 days after it was made, and `v0.1.0` never deletes it. (A later start of the target version still makes a new copy: `holds_the_state` in `store/copy.rs` compares `app.completeStartId`, which each complete start of the earlier version changes. For a database of `v0.1.0` with the same migrations, it always makes a new copy; `write_copy` deletes it again when it has the same bytes.)

## 9. The UI

### 9.1 The places

- **Sidebar, at the bottom:** one line "Version 0.3.0 is available" for an offer that is not skipped. It is a button. During a download it shows the progress. The app opens no dialog by itself, except at the end of a download that the user started.
- **The dialog "Update":** the version, the date, the first lines of the notes, and the buttons of the state.
- **Settings, group "Updates":** the version of the app, the switch, "Check now" with the time and the result of the last check, and the offer, also a skipped one. A build with no public key shows "Updates are not set up in this build".
- **After a restart:** one line "Updated to 0.3.0", or "The update to 0.3.0 failed" with the error and "Try again".

### 9.2 The texts of the dialog

| State | Text | Buttons |
| --- | --- | --- |
| Offer, `Install` | "Version 0.3.0" and the notes. On macOS also: "After the update, macOS can ask again for access to your folders." When the minor version changes (for example 0.2.4 to 0.3.0) also: "Update the phone app too." (phone design 7.5) | **Update and restart**, Release page, Skip this version |
| Offer, `DebPackage` | "Download the new package and install it with apt." | **Open release page**, Skip this version |
| Offer, `ReadOnlyPlace` | "The app runs from a place that it cannot change. Quit it, move AI Chatrooms to the Applications folder, and start it there." | **Open release page** |
| Offer, `NoWriteAccess` | "The app cannot change its own files in this place." The path. On macOS also: "macOS does not let the app update itself here." | **Open release page** |
| Offer, `SharedPlace` | "Other accounts on this computer can change the app in this place, so it does not update itself here. Move it to a folder that only you can change, or download the new version." The path. | **Open release page** |
| Offer, `AppImageMissing` | The path, and "Download the new version and replace this file." | **Open release page** |
| Offer, `UnknownPackage` | "The app does not know how it was installed, so it does not update itself. Download the new version from the release page." | **Open release page** |
| `Downloading` | "Downloading 12 of 90 MB". With no total: the count only | Cancel |
| `Confirm`, no agent works | "The update is ready. The app restarts to install it." | **Restart now**, Later |
| `Confirm`, agents work | "The update is ready. These agents work now:" with the room and the name of each. "If you restart now, their replies in progress are lost. The agents start this work again after the restart, and can do a part of it two times." | **Restart when they finish**, Restart now, Cancel |
| `Confirm`, remote access on | The text of the row above or the row "no agent works", and: "Remote access is on. After the restart, this computer can show a question, and the phone waits until someone answers it." On macOS with the ad-hoc signature (`UpdateStatus.adHocSignature`, which the core reads from the code signature of its program, section 4.1) the second sentence is: "After the restart, the phone cannot connect until somebody types the password at this computer." (phone design 22.1) | **Restart now**, Later |
| `Waiting` | "New turns wait. The app restarts when these agents finish:" with "waits for your approval" where it is true. "Messages between agents wait for the moderator until the restart." | Restart now, Cancel |
| `Installing` | "Installing. The app restarts by itself." The page covers the window and has no button | - |
| `Broken` | "The update failed, and the app could not be put back. Your data is safe. The earlier app is at <path>." The path is `previousApp`; with no path the last sentence is left out | Open release page |
| Error | "The update failed: <text>. The app did not change." | **Try again**, Release page |

- "The path" in the rows above is `UpdateOffer.path` (U5). "On macOS" means `UpdateStatus.system` is `macos`.
- **Remote access not known** (issue #604). The UI reads the state of remote access with `get_remote_access` at the start and at `core://resync`, and takes the view of the payload of each `remote://changed` with no read: `on` (the state `on` or `starting`), `off`, or `unknown` (before the first answer, or after a failed first read; a later failed read keeps the last known value). Only `off` gives the rows with "Restart when they finish". With `unknown`, the row is "`Confirm`, remote access on" with the sentence "The app cannot tell if remote access is on. If it is on, after the restart this computer can show a question, and the phone waits until someone answers it." On macOS with the ad-hoc signature: "The app cannot tell if remote access is on. If it is on, after the restart the phone cannot connect until somebody types the password at this computer." The core refuses `confirm_update(when_idle)` while remote access is on or starting, whatever the UI shows.
- **The first focus** (review of PR #578, P1-1 and P3-a). The dialog can open by itself while the user types (9.1). So the first focus never goes to a button that changes something in the core (**Update and restart**, **Try again**, **Restart now**, **Restart when they finish**, Skip this version, Cancel, and Close of the Error row, which removes the error), also when it is the first button of the row. The first focus goes to Later, else to a Close that only closes the dialog, else to the title of the dialog (the rows "`Confirm`, agents work" and Error). Later and the other Close buttons only close the dialog. A first button that changes nothing in the core (**Open release page**, which opens the browser) keeps the first focus. When a new row removes the button with the focus, the focus goes to the first-focus control of the new row. The dialogs of Delete room, the trust of a repository and "Full auto for every agent" have the same rule. A key press that was meant for the composer never starts a step.
- **The switch off** (5.2). The core refuses `start_update` and `check_for_update`, so the rows "Offer, `Install`" and Error, and the line after a restart, have no **Update and restart** and no **Try again** while "Check for updates" is off. They show: "Updates are off. Turn on “Check for updates” in the settings to update the app here." The other buttons stay.
- **Close** of the Error row calls `dismiss_update_result`, so the offer with "Skip this version" comes back. The dialog also opens by itself when a download ends with an error or with a reason to open the release page (rows 4 and 6 of section 7), not after a cancel.
- **`Broken`**: the core has stopped, so the only way out is a quit of the app. Below the text the page says: "Quit the app. Then install the new version from the release page."
- A member with the hold shows "Held: the app updates".
- The UI ignores the errors of other commands during `Installing`.
- The logic (which text, which button, the progress text) is in a file with no React, with its own tests. The styles are our CSS. No new npm package.
- No system notification in this version.

## 10. The release

### 10.1 What each release holds

The build jobs (`macos`, `windows`, `linux`) stay as they are: `contents: read` and no secret. They also make:

- **The macOS update file.** After the signature check of the app: `COPYFILE_DISABLE=1 tar --no-mac-metadata -czf AI-Chatrooms_<version>_aarch64.app.tar.gz -C <folder> "AI Chatrooms.app"` (as the spike did). Then unpack it, run `codesign --verify --deep --strict` on the result, and give its name and SHA-256 as job outputs.
- Windows and Linux use the files of a first install: the NSIS installer and the AppImage.
- **The notes:** `docs/releases/<version>.md`, plain text, at most 600 characters. A run for a tag with no such file fails.

`attest` attests the update file of macOS too, and `SHA256SUMS` has it.

Then the three update files get a signature, `latest.json` is written, and both are added to the draft (section 10.2). **Only a release from a tag `v*` gets update signatures.** A draft run from `develop` or `main` has the update files and no signature. The reason: a signed package stays valid for its version for ever, also after its draft is deleted (section 11, T2). With D10, the same rule applies to the certificate signature of the app.

**How a release from a tag starts** (the workflow of PR #503, issue #497). No tag starts the workflow. For a release that apps update to:

1. Raise `version` in `src-tauri/Cargo.toml` (and `Cargo.lock`), in `mobile/src-tauri/Cargo.toml` (and `mobile/src-tauri/Cargo.lock`) and in `mobile/src-tauri/tauri.conf.json` with a PR (`scripts/release-version.mjs` stops the run when the phone app has another version). A pre-release has a version of the form `0.2.0-rc.1`.
2. Push the tag `v<version>` on the merged commit. The tag ruleset lets only the owner do this.
3. Start the run from the tag: `gh workflow run release.yml --ref v<version> -f draft_release=true`.

The first job `version` of #503 accepts this run: the version has no published release, and the run is from its tag. The condition `startsWith(github.ref, 'refs/tags/v')` of the jobs `sign` and `macos_sign` holds for it. A run from `develop` makes a draft with no update signature and no `latest.json`: use it only for a look. If such a draft is published, no app sees it as an update, and no app sees an update until the next release from a tag.

`scripts/write-latest-json.mjs` writes `latest.json` from the version, the notes file and the three `.sig` files. It uses no key. `scripts/verify-update-files.mjs` checks the result (section 10.5).

Before each release from a tag, the release workflow also checks that `plugins.updater.pubkey` in `tauri.conf.json` equals the repository variable `UPDATER_PUBKEY` that the owner sets in S3. A missing `plugins.updater` fails a release from version 0.2.0 on. So no release ships a public key that the owner does not hold (section 3).

As built (U6): the job `version` makes these checks in a run from a tag, before the builds start: the version form, the notes file (`write-latest-json.mjs --check-notes`), and the updater configuration (`verify-update-files.mjs --check-config`). A pre-release counts as its version: `0.2.0-rc.1` also needs `plugins.updater`, because the proof of section 12.4 updates from rc.1 to rc.2. The configuration check also refuses each setting of section 3 that weakens the updater: `requireSignedVersion` not true (and the spelling `require-signed-version`), `allowDowngrades` or `allow-downgrades` or a `dangerous…` key at any depth, and endpoints other than exactly the one of section 3. `plugins.updater.pubkey` and `UPDATER_PUBKEY` must be the same text, one line of base64 with no space and no line end, because the plugin decodes the key as it is. The output `sign` of the job `version` is `true` only for a draft run from a tag with `plugins.updater`. A run from a tag of a version below 0.2.0 with no `plugins.updater` makes a draft with no signature.

### 10.2 The protected jobs

The owner decided on 29 December 2026 that the key is a GitHub secret. The alternative that the owner did not choose: the owner signs the three files on the owner's computer after each draft, and the key never goes to GitHub.

**The access rules.**

- The update signing key (`TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) and, with D10, the certificate (`MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`) are secrets of the GitHub environment `release-signing`, not of the repository.
- The environment permits only tags `v*`. A ruleset on the tags `v*` lets only the owner create, change or delete them.
- Decision D4: the environment has the owner as the required reviewer, so each job of the environment waits for the approval of the owner. A release from a tag has three such jobs (`macos_sign`, `sign` and `sign_apk`), so it needs three approvals (before S6, `macos_sign` waited only to give a warning).
- **What the approval does:** it stops a run that the owner did not expect, for example a run that was started from a wrong tag by mistake. **What it does not do:** it does not stop a tool that acts with the owner's GitHub login. Such a tool can also push a tag and approve the deployment. Agents of this app run as the owner's user, so a login that they can use gives them this access. Then the tool can also change a workflow file and use or copy the key.
- Before each approval, the owner compares the workflow files with the last signed release (`<last tag>` is the tag of that release):

  ```sh
  git fetch origin --tags && git diff <last tag> <new tag> -- .github/workflows/ scripts/write-latest-json.mjs scripts/verify-update-files.mjs mobile/scripts/sign-apk.sh mobile/scripts/android-cert.sha256
  ```

  Each change must be one that the owner knows. With no change, approve. `mobile/scripts/sign-apk.sh` and `mobile/scripts/android-cert.sha256` are in the command because the job `sign_apk` runs `sign-apk.sh` with the Android signing key and reads `android-cert.sha256` (`docs/design-phone.md`, section 20.2).

**The job `macos_sign`** (D10). `needs: [macos]`, `runs-on: macos-15`, `permissions: {}`, `environment: release-signing`, only for a tag `v*`. It downloads the app of the job `macos` (an archive that keeps the bundle), creates a keychain of its own with a random password, imports the certificate, signs the app with `/usr/bin/codesign --force --options runtime` and the entitlements of the commit, deletes the keychain, checks the signature and the designated requirement, makes the DMG with `/usr/bin/hdiutil` and the macOS update file with `tar`, and gives their names and SHA-256 as outputs. It has the rules 1 to 6 of the job `sign` below. Its key step runs `/usr/bin/security` and `/usr/bin/codesign` by absolute path. A job `macos_verify` with no secret then starts the signed app with the smoke test of today. The job `sign` takes the macOS update file of `macos_sign`.

**The job `sign`.** `needs: [macos, windows, linux]` (and `macos_sign` and `macos_verify` with D10), `permissions: {}`, `environment: release-signing`, and the `if` of the job `release` plus `startsWith(github.ref, 'refs/tags/v')`. It has no checkout, no npm and no cargo. It runs three pinned third-party programs: the action that downloads artifacts and the action that uploads them, each pinned by its commit hash, and the checked `cargo-tauri` binary. It has these rules:

1. Each value from another job (the file names, the hashes, the version) goes into a step only through `env:`. No `${{ needs.*.outputs.* }}` is in a `run:` script of this job. Each step checks each value against a strict pattern before use: a file name of the form of the three update files, 64 lowercase hex characters, a version of the form `MAJOR.MINOR.PATCH` with an optional `-rc.N`.
2. The notes come as a file in an artifact, with a size limit, not as a job output.
3. The job downloads the three artifacts and compares the names and the SHA-256 of each file with the outputs of the jobs that made them.
4. The job downloads `cargo-tauri-x86_64-unknown-linux-gnu.tgz` of the release `tauri-cli-v2.13.0` and checks its SHA-256 (`b1c20ce3911604d27a61b7c7db67bf621e316c6e9d75f52c4b77d78c7069d42a`, from the GitHub API on 29 December 2026). Not tested: this file on `ubuntu-24.04`.
5. **The one step with the key** runs the checked binary by its absolute path and passes the key through the environment only: the binary gets only the two key variables (`/abs/path/cargo-tauri signer sign --app-version <version> <file>`). A change of `PATH` or of other variables by an earlier step thus has no effect. The step fails with a fixed text when a key variable is empty or ends with a line end, before the binary starts. It prints no variable, no value and no length of a value, and writes no key to a file.
6. No step before the key step writes to `GITHUB_PATH` or `GITHUB_ENV`.
7. After the key step, the job uploads the three `.sig` files as the artifact `release-signatures` and gives their names and SHA-256 as outputs.

**The job `verify`** (`contents: read`, no secret, a checkout) writes `latest.json` with `scripts/write-latest-json.mjs`, runs `scripts/verify-update-files.mjs`, and gives the SHA-256 of `latest.json` as an output. `attest` then also attests the `.sig` files and `latest.json`, `SHA256SUMS` has them, and `release` uploads them.

As built (U6):

- **Rule 2.** The job `sign` does not use the notes. The job `verify` reads `docs/releases/<version>.md` from its own checkout of the same commit. So no notes text passes between jobs, as a job output or as an artifact. The job `version` checks the file before the builds.
- **Rule 5.** For each file, a subshell reads the names of the exported variables and of the shell functions first (`compgen`). When that read fails or gives no name, the step stops with a fixed text, and the CLI does not start. Then the subshell removes each exported variable but the two key variables, and each shell function, and becomes the CLI (`exec`). The version and the file name are shell variables that are not exported. An environment entry whose name is not a shell name would stay, but nothing in the job can set one (rule 6; the `env:` of the workflow has only `CARGO_TERM_COLOR`). `scripts/release-workflow.test.mjs` runs this subshell with a program that prints its environment and with two exported functions, and checks that only the two key variables reach it. It also checks that with no `compgen` the step stops before the program.
- **Rule 1, the build values.** Each job after the builds (`sign`, `sign_proof`, `verify`, `attest`, `release`) checks that the macOS build gives the version and the tag of the job `version`, and the Windows and Linux builds its version. `release` takes its tag and its version from the job `version`. An error line of these jobs holds no value of another job: only fixed text, the version of the job `version`, and hashes that passed the hash pattern.
- **The job `sign_proof`** (no permission, no environment, no secret) has the steps of `sign`, but its step "Make a throwaway key" makes a key with the checked CLI and a random password, masks both in the log, and gives them to the key step in place of the secrets. Only a run with the input `signing_proof` on and `draft_release` off, not from a tag, starts it. `verify` then checks its files with the throwaway public key (an output of `sign_proof`), only when `sign` did not pass. `attest` and `release` never run with it: a proof run makes no attestation, because an attestation is public and the workflow cannot delete it. A proof run thus leaves only the artifacts of the run, which expire after 7 days. A run with `signing_proof` on and `draft_release` on, or from a tag, ignores `signing_proof` and tells so in a notice of the job `version`. It is the proof of the acceptance of U6, and of each later change of the steps of `sign`: `gh workflow run release.yml --ref <branch> -f draft_release=false -f signing_proof=true`. `scripts/release-workflow.test.mjs` checks that the two jobs have the same steps but the key, and the rules 1, 5 and 6 and the pins. The same proof run also starts the job `sign_apk_proof`: the steps of `sign_apk` (the Android signing of the phone app, `docs/design-phone.md`, section 20.2), with no environment, and with a throwaway key store and its certificate SHA-256 that its step "Make a throwaway Android key" makes in a temporary folder, in place of the four Android secrets and of `mobile/scripts/android-cert.sha256` of the commit. No release and no attestation takes its `.apk`. The test checks that `sign_apk` and `sign_apk_proof` have the same steps but the key.
- In a proof run with no notes file, `verify` writes a fixed text. In a run from a tag, a missing notes file fails `verify` too.

GitHub skips a job when a job in its `needs` was skipped, so `attest` and `release` need an explicit condition: the build jobs passed, and `macos_sign`, `macos_verify`, `sign` and `verify` passed or were skipped. A failure of one of them must stop `attest` and `release`. As built (U6), both also need `sign_proof` skipped; as built (U10), also `macos_sign_proof`, and `macos_verify` passed when `macos_sign` passed. `scripts/release-workflow.test.mjs` pins each condition as a whole and computes the jobs of each kind of run from them.

The rule of GitHub is wider than the direct `needs`: "If a run contains a series of jobs that need each other, a failure or skip applies to all jobs in the dependency chain from the point of failure or skip onwards" (workflow syntax, `jobs.<job_id>.needs`), and "A default status check of `success()` is applied unless you include one of these functions" (expressions, status check functions). So each job with a job that can be skipped anywhere in its chain of `needs` has `!cancelled()` in its condition and checks the result of each job of its `needs`: `macos_verify`, `sign`, `sign_proof`, `verify`, `attest` and `release`. A test of `scripts/release-workflow.test.mjs` checks this rule for each job of each workflow file.

As built (U10, issue #513):

- **The names.** `macos_sign`, `macos_sign_proof` and `macos_verify`, with `_` as the other jobs of the file (`sign_apk`, `sign_proof`). The test of the conditions reads `needs.<job>` as one word.
- **The condition of `macos_sign`:** `inputs.draft_release && startsWith(github.ref, 'refs/tags/v')`, as `sign_apk`. It does not depend on the updater configuration. `needs: [version, macos]`.
- **The four states.** The key step decides from the two secrets and the file `src-tauri/macos-release-cert.pem` of the commit, as `sign_apk` decides from the Android key and `android-cert.sha256`:

  | Secrets | `macos-release-cert.pem` | Result |
  | --- | --- | --- |
  | None | No | `signed` "false" and a warning. The release has the ad-hoc app of the job `macos` (the state before S6; the commit now has the file, so a run from a tag no longer has this state) |
  | Both | Yes | The app has the certificate signature |
  | Both | No | The job fails with a fixed text |
  | None | Yes | The job fails with a fixed text |

  One of the two secrets alone, a password that ends with a line end, a file that holds no certificate, a certificate that does not have exactly one Basic Constraints extension with `CA:FALSE` and the extended key usage `codeSigning`, and a Developer ID of the job `macos` together with the certificate also fail the job. With no secret, no file and a Developer ID of the job `macos`, the app keeps the Developer ID signature, with no warning.
- **The key step.** The two secret values go into shell variables that are not exported, before the step starts a program, so no program gets a secret variable. The identity is the SHA-1 of the certificate of the commit, so codesign uses no other identity, and a `.p12` of another certificate fails. One difference from rule 5 of `sign`: `security import` takes the password of a PKCS #12 file only as an argument. So `/usr/bin/openssl` (the LibreSSL of macOS) reads the secret file with the password in its environment (`-passin env:`), and writes a copy with a random one-time password, through two pipes, with no key in clear on the disk. The keychain has a random password too. Both random passwords are arguments of `/usr/bin/security`, but they protect only files of this step, in `$RUNNER_TEMP/macos-sign`, which the trap deletes. The secret file itself (encrypted) is in that folder during the step, as the Android key store of `sign_apk`. codesign runs with `--timestamp=none` (no request to the time server of Apple) and with no entitlement: the app has none, and the job `macos` checks it. The key step runs `/bin/bash --noprofile --norc -p`, so each program of the step, the shell too, has an absolute path, and the shell reads no `BASH_ENV`, `ENV`, `SHELLOPTS` or function from the environment.
- **The search list of keychains.** `man codesign` says that `--keychain` limits the search for the identity to that file, but that the file is not searched for the certificate chain unless it is also on the search list of the user. The step saves the search list to `$RUNNER_TEMP/macos-sign-search-list.txt`, puts its keychain first on the list for codesign, and puts the saved list back after codesign (and in the trap). Before codesign it prints facts with no secret: the version of `/usr/bin/openssl`, the extensions of the certificate, `security find-identity -p codesigning` for its keychain, and the search list before and after the change. The first proof run (run 53020230080, 31 December 2026) failed at codesign with "The specified item could not be found in the keychain". It signed with the certificate of the OpenSSL 1.1.1 of `PATH`, which had two Basic Constraints extensions, and the keychain was not on the search list. The second proof run (run 53035542279, 31 December 2026, commit `1960292c`) changed both, and codesign signed both builds. It does not show which of the two changes made codesign work. Its facts: the certificate of `/usr/bin/openssl` (LibreSSL 3.3.6) has one Basic Constraints (`CA:FALSE`); `security create-keychain` did not add the keychain to the search list (before the change, the list had only the login keychain); `security find-identity -p codesigning` lists the identity with `CSSMERR_TP_NOT_TRUSTED` and says "0 valid identities found", and codesign signs with it all the same. The owner sees the same "not trusted" result for the certificate of S6: it is not an error, because macOS does not trust a self-made certificate (section 2.5).
- **The keychain is deleted in each case:** by the trap of the key step (also after a failure of codesign; the test runs this case, also with a `delete-keychain` that fails, where only the trap puts the list back), and again by the step "Delete the keychain" with `if: always()`. That step prints the search list before and after (a failed print does not stop it), deletes the keychain, puts the saved list back when the list differs, and fails when `security` cannot read the list, when the keychain is still there or on the list, or when the list is not the same as the saved one (the test runs a restore that fails). The tests run each step with the shell options of the runner.
- **The check of the designated requirement** is `identifier "<identifier of tauri.conf.json>" and certificate leaf = H"<SHA-1 of the certificate in DER form>"`. `macos_sign` checks it for each bundle that it signed, and `macos_verify` checks it again from its own checkout, for the app in the DMG and in the update file. Each check runs `codesign --verify --deep --strict -R="<requirement>"`, so the signature must satisfy the requirement, and also compares the text of the requirement. The check step of `macos_sign` reads the details with `codesign --display --verbose=3`: codesign prints `CDHash=` only from level 3 (`Authority=` from level 2; `Signature=adhoc`, the flags and `TeamIdentifier=` from level 1). The step fails when the CDHash is not 40 hex characters. Run 53035542279 used level 2, read no CDHash for the two builds, and failed with a false "Two builds have the same code". Section 16 puts this check "in `verify`": it is in `macos_verify`, because the job `verify` runs on Linux, which has no `codesign`, and runs only when `sign` runs. `sign` and `sign_proof` need `macos_verify`, so no file gets an update signature before this check passed (T2).
- **The files.** The artifact `release-macos-signed` has the two names of `release-macos`. When `macos_sign` gives `signed` "true", `sign`, `verify`, `attest` and `release` download it and compare it with the hashes of `macos_sign`; else they take the files of the job `macos`, as before. `hdiutil create -fs HFS+ -format UDZO` makes the DMG from a folder with the app and a link to `/Applications`. **A known loss:** it has no background picture, no window layout and no volume icon. The DMG of Tauri places the app and the link to `/Applications` side by side; the DMG of `hdiutil` opens as a plain Finder window. The signature itself makes no other difference that a user can see.
- **`macos_verify`** runs when one of the two signing jobs passed. When nothing was signed, it gives a notice and passes, so `sign` still ran in a release from a tag before S6. Else it checks the hashes, the designated requirement, the version and the link to `/Applications`, and runs `scripts/release-smoke.mjs` on the app of the DMG.
- **The proof** (`macos_sign_proof`, no environment, the input `signing_proof`, as `sign_proof`). Its step "Make a throwaway certificate" runs the two commands of section 13 with `/usr/bin/openssl`, with only `-passout env:PROOF_PASSWORD` added, and checks the extensions as the key step does. It only prints the version of the `openssl` of `PATH` (on `macos-15`, the OpenSSL 1.1.1w of Homebrew, which adds a second Basic Constraints extension). It also makes a second build: a copy of the app with the version 9.9.9 in its `Info.plist`, so its code (and its CDHash) differs. The key step signs both. The check step fails when the two CDHashes are the same, and shows the one designated requirement of both in a notice. `macos_verify` takes the SHA-1 of the throwaway certificate (the output `certificate_sha1`) only when `macos_sign` did not pass. `scripts/release-workflow.test.mjs` checks the same steps but the key, the commands of section 13, the conditions, each state of the table above, and the success path and a failure of codesign with stand-ins for `security` and `codesign` (the test uses no keychain). It also runs the check steps of `macos_sign` and of `macos_verify`, and the step "Delete the keychain", with stand-ins, once for each wrong case (another requirement, a signature that does not satisfy the requirement, an ad-hoc signature, no hardened runtime, entitlements, two builds with the same CDHash, another version, no link to `/Applications`, another app in the DMG, a keychain left on the search list).
- **The approval.** A release from a tag waits at `macos_sign` too, after the macOS build: one more approval in the environment `release-signing` (D4). Before S6, the job waited for the approval only to give the warning.
- **The defect of the conditions of `sign` and `sign_proof` (found by run 53043025206, fixed in U10).** U10 added `macos_verify` to the `needs` of `sign` and `sign_proof`, and their conditions had no status function. GitHub then added `success()`, which is false when a job anywhere in the chain is skipped. `macos_verify` needs `macos_sign` and `macos_sign_proof`, and one of them is skipped in each kind of run. In run 53043025206 (attempt 2) each build job and `macos_verify` passed, and `sign_proof` and `verify` were skipped. In a run from a tag, `sign` would have been skipped by the same rule. `tauri.conf.json` has `plugins.updater`, so `attest` and `release` need `sign` and `verify` to pass: they would have been skipped too, and the run would have made no draft at all (the simulator of the test gives this for the file of `c004926e`). So the defect stopped the draft. It did not make a draft with no update files. The test simulator of the workflow checked only the direct `needs`, so it did not see this; it now follows the rule over the whole chain. The fix: the conditions of `sign` and `sign_proof` have `!cancelled()` and need each job of their `needs` to pass, `macos_sign` (or `macos_sign_proof`) and `macos_verify` too. `verify` and `macos_verify` now also check each job of their `needs`. The states of section 10.2 for `sign` in a run from a tag:

  | State | `macos_sign` | `macos_verify` | `sign` |
  | --- | --- | --- | --- |
  | No secret, no `macos-release-cert.pem` | Passes, `signed` "false", a warning | Passes, a notice | Runs, with the ad-hoc files of `macos` |
  | Both secrets and the file | Passes, `signed` "true" | Checks the signed files; passes or fails | Runs with the signed files only when `macos_verify` passed |
  | Secrets, no file | Fails | Skipped | Skipped |
  | File, no secret | Fails | Skipped | Skipped |

  A failed, skipped or cancelled `macos_sign` or `macos_verify`, or a failed build, stops `sign`: it never signs the files of `macos` in place of the signed ones. **Not proven until the first run from a tag** (no proof run goes through `macos_sign`, `sign`, `attest` or `release`): the job `macos_sign` itself in a real run, that is the real secrets of the environment with the committed `macos-release-cert.pem` (the state after S6), and the approval of the environment `release-signing` for `macos_sign`; that `sign` runs after `macos_sign` and `macos_verify`; and `attest` and `release` with the files of `release-macos-signed`. The first run from a tag (owner step S4, section 12.4) is this proof. The runs of the two pre-releases gave it on 1 January 2027 ("Checked by the first runs from a tag" below). The state with no certificate (the warning) no longer occurs in a run from a tag, so no run will show it on the runner.
- **Checked by the fourth proof run** (run 53055890842, commit `a725662c`, ended `success` at 00:39 UTC on 1 January 2027; each build job passed, also Linux): `macos_sign_proof` signed two builds with two different CDHashes (`25e4f614…` and `ea889ca5…`) and one designated requirement (`certificate leaf = H"dbab15c1…"`), both with `flags=0x10000(runtime)` and `Authority=AI Chatrooms Release Signing`; the step "Delete the keychain" was clean, with the search list as before (the login keychain only); the signed DMG (`a26e71db…`) and the update file (`630bec55…`) went into `release-macos-signed`; `macos_verify` checked both files, and the smoke test passed on the signed app of the DMG. **`sign_proof` ran** after `macos_verify`: it took the artifact of `macos_sign_proof` (the same digest `7bca5a92…` and the same file hashes, not the files of `macos`), and signed the three update files (macOS, Windows and the AppImage). **`verify` ran:** it checked the three update files and their signatures, wrote `latest.json` with the three platforms (`439724f8…`), and checked it with the throwaway public key of `sign_proof`. Skipped, as the simulator gives for a proof run: `macos_sign`, `sign`, `sign_apk`, `attest` and `release`.
- **Checked by the third proof run** (run 53043025206, commit `c004926e`; the macOS jobs ran in attempt 1, and attempt 2 kept their results): the key step runs `/bin/bash --noprofile --norc -p -eo pipefail`; codesign signs two builds; the check step reads two CDHashes at level 3 (`a7ec6479…` and `f4fa0e8d…`) with one designated requirement; the DMG of `hdiutil` and the update file are made and uploaded; `macos_verify` checks the hashes, `codesign --verify -R`, the designated requirement and the version of the app in the update file and in the DMG, and the link to `/Applications`; and the smoke test passes on the signed app of the DMG (the core is ready, the app and its child processes stop). Not checked: `sign_proof` and `verify` after it (skipped by the defect above).
- **Checked by the first proof run** (run 53020230080): the sparse checkout of a file that the commit does not have, the throwaway step, `security create-keychain`, `import` and `set-key-partition-list` on the runner, and the trap and the step "Delete the keychain" after a real failure. **Checked by the second proof run** (run 53035542279): codesign signs two builds with the throwaway certificate on the runner; the change of the search list and its restore (the list before and after the step is the login keychain only); a clean step "Delete the keychain"; `codesign --verify -R` for both real signatures; both builds have `flags=0x10000(runtime)`, `Authority=AI Chatrooms Release Signing`, no entitlements and the same designated requirement. The fourth proof run checked `sign_proof` and `verify` after `macos_verify`.
- **Checked by the first runs from a tag** (1 January 2027: run 53086181571 of `v0.2.0-rc.1`, whose attempt 2 ran the jobs after the builds, and run 53097092922 of `v0.2.0-rc.2`; `docs/drivers.md`, "The update proof before `v0.2.0` (#485)"): each point of "Not proven until the first run from a tag" above. `macos_sign` waited for its approval in `release-signing`, and then signed the app with the real secrets and the committed `macos-release-cert.pem`: `Authority=AI Chatrooms Release Signing`, `flags=0x10000(runtime)`, and the designated requirement with `certificate leaf = H"6d34f2e5…"` (section 13) for both versions, with two different CDHashes. `macos_verify` checked the signed files and passed the smoke test. `sign` and `sign_apk` waited together after all builds, `macos_sign` and `macos_verify`, so `sign` ran after both. `sign` signed with the real update key, `sign_apk` signed the `.apk` with the certificate of `mobile/scripts/android-cert.sha256`, and `verify`, `attest` and `release` passed. The SHA-256 of the DMG and of the update file in `SHA256SUMS` of each pre-release are the outputs of `macos_sign`, so `release` took the files of `release-macos-signed`. The draft of rc.1 had the pre-release flag. One more fact: the rerun of the failed jobs of rc.1 (attempt 2, after a Linux smoke test that could not install the packages of one distribution) did not run `macos_sign` again and asked for no new approval for it.

### 10.3 What the jobs cost and risk

- **Cost for the owner:** one approval for each job of the environment in each release (D4): `macos_sign`, `sign` and `sign_apk`, and the review of the workflow changes.
- **Risk:** the keys are in GitHub. A person or a tool with the owner's GitHub login can use them or copy them. The tag rule, the ruleset and the strict job rules stop mistakes and limit what the code of a build job can reach. They do not stop the owner's login.

### 10.4 `latest.json`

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

`latest.json` itself has no signature. Section 11 has the effect.

### 10.5 The verify script

`scripts/verify-update-files.mjs`, with `node:crypto` only. It takes the public key from `src-tauri/tauri.conf.json` of the checkout, or from `--pubkey <file>`, and checks:

- each signature against its file and the key;
- the signed version (`version:<version>` in the trusted comment);
- `latest.json`: exactly the three keys, each URL has this repository, this tag and the right file name, and each signature equals its `.sig` file.

It finds a wrong key before a release is public. A change of `pubkey` in `tauri.conf.json` makes it fail for files of the true key. The owner uses the same script to test a backup (section 13).

As built (U6), the command lines:

- `--file <file> --version <version> [--pubkey <file>]`: one file and `<file>.sig` (section 13, step 10).
- `--dir <folder> --version <version> --latest <latest.json> [--notes <file>] [--pubkey <file>]`: the three update files, their `.sig` files and `latest.json` (the job `verify`).
- `--check-config --version <version>`, with `UPDATER_PUBKEY` in the environment: prints `configured` or `absent` (the job `version`, section 10.1).

The check is stricter than the plugin: it accepts only the prehashed form `ED` of the Tauri CLI (the plugin also accepts the legacy form `Ed`), and the signed version must be the exact text of the version (the plugin compares versions). `latest.json` must have exactly the keys `version`, `notes`, `pub_date` and `platforms`, and each platform exactly `url` and `signature`; each URL must be exactly `https://github.com/adam-hanna/ai-chatrooms/releases/download/v<version>/<file name>`. Each signature (a `.sig` file and a signature of `latest.json`) and the public key must be one line of base64 with no space and no line end: the plugin decodes them as they are, with no trim, and has no plain-text form. Only a `--pubkey` file can have one line end at its end. The notes refuse a link, an HTML tag, a control character (C0 but a tab and a line end, DEL and C1), and each mark that changes the direction of the text (U+061C, U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069). The tests are `scripts/update-files.test.mjs` (Vitest, with keys that the test makes at run time, and one case with the `tauri signer` of `node_modules`) and `scripts/release-workflow.test.mjs`.

### 10.6 The draft and the publish

- `release` adds `--prerelease` when the version has a `-` (section 12.4).
- The text of the draft gets one line on the update from the app. For `v0.2.0` it also says: "Version 0.1.0 has no updater. Install 0.2.0 by hand one time."
- An installed app sees a release only after the owner publishes it. Publish it with "Set as the latest release" on. **Never delete `latest.json` from the latest release**, except to stop a bad update.

**To stop a bad update:** delete `latest.json` from the release. The apps then see no update. Then publish a higher version with the repair. This does not stop a person who can change the releases (section 11, T2).

## 11. Threat model

The updater replaces the program of the user, so a fault here affects each user. The boundary: only a package with a signature of the owner's key, for a newer version, is installed.

| # | Case | Protection | What stays |
| --- | --- | --- | --- |
| T1 | A download is changed or damaged | The signature is checked after the download and again at the install | None known |
| T2 | Someone can change `latest.json` or the files of a release, but does not have the key | The signature. No package without it is installed | The person can hide an update, show a false version and notes, or stop the download. The person can also offer **each package that was ever signed for a version newer than the installed one**: a withdrawn version, or a pre-release of a later version. A delete of `latest.json` does not stop this. So only releases from tags get a signature (section 10.1), no test build gets the real key, and a pre-release of a later version is signed only for the proof before its release (section 12.4). Notes are plain text, with no link |
| T3 | An old release with a known fault is announced as a new one | `requireSignedVersion`, and only a newer version is an offer. The pre-releases `0.2.0-rc.N` are older than `0.2.0` | A signed package of a version newer than the installed one: T2 |
| T4 | Someone gets the signing key and can change a release | A secret of one environment, only for tags `v*`, used by one step of one job (section 10.2); the backup of the owner | **Such a person can install a program on each computer that updates.** The key cannot be revoked. From 31 December 2026 the copy of the key file that the owner keeps (section 13, S3, step 11) is one more place of the key; its password is its only protection. The approval catches a mistake; it does not stop a tool that acts with the owner's GitHub login. The answer: delete `latest.json`, tell the users, and publish a version with a new public key. While the owner still holds the old key, that version can carry the signature of the old key, and the apps update to the new key by themselves. After a theft, the person can do the same: so each user must install the next version by hand |
| T5 | The owner loses the key | A backup in two places, tested one time (section 13); from 31 December 2026 also the copy that the owner keeps (section 13, S3, step 11) | No installed app can update again. Each user installs one version by hand. A planned change of the key before a loss needs no step of the users (T4) |
| T6 | A dependency or a tool of a build job changes the program before the signature | Lockfiles, pinned actions, checked tools, no secret in the build jobs. The dependency cannot read the key | The signature proves who released the file, not that its code is good. This is also true for a download by hand |
| T7 | The tool that signs is changed | Pinned by SHA-256, started by its absolute path with only the key variables | A fault in the pinned version itself |
| T8 | The webview runs text of an agent as code | The webview has no permission of the plugin and gives no URL, path or version to install | It can start a true update, which stops the agents after a click |
| T9 | An agent wants to start or stop an update | No bus tool for it | An agent with Full auto runs as the user and can change the files of the app without the updater |
| T10 | `AICHATROOMS_UPDATE_ENDPOINT` is set by another program | A release build accepts only the releases of this repository; the signature; a log line | As T2. A program that can set it already runs as the user |
| T11 | On Windows, another program changes the installer between the check and its start | A new temporary folder of the user | A program of the same user can do it. It can also change the installed app |
| T12 | The database copy shows the text of the rooms | The modes of the database (0700 and 0600); usually one copy; 30 days; Delete room deletes it first | As for the database itself |
| T13 | GitHub learns who uses the app | No identifier; the switch | The IP address and the time of a check |
| T14 | Someone gets the certificate key of D10 | The rules of T4. Owner decision of 31 December 2026 (section 13, S6, step 4): the owner keeps the files of S6 on the owner's computer. The deletion of step 4 is the safer choice | The person can make a program that macOS takes for AI Chatrooms: it gets the folder permissions and the keychain items of the app, also the items of the phone design. It still needs the update signature to reach a user through the updater. The answer: a new certificate in the next release (one more round of questions for each user) |

## 12. Tests

### 12.1 Unit and core tests (each PR, each system)

- `place.rs`: each row of section 6, and an unknown build never gives `Install`.
- `UpdateService` with a fake `UpdateSource`, a fake `AppLife` and a manual clock: each row of section 7; the switch off gives zero calls of the source, also at the start and during a download; a build with no public key gives zero calls; a second `start_update` is refused; a panic in a step removes the hold; the end of a download always gives `Confirm`.
- The hold, with the real hub and `FakeDriver`: no turn starts between "on" and "off"; a post in this time is stored; "off" wakes each member; a batch that the hub gave out just before "on" is in the answer, also before the supervisor wrote `running`; each refused path of section 7.1 is refused, and each permitted path works; the gate escalates no item during the hold, and an item whose limit passed gets a new limit at "off"; `recover` clears a stored `app_update` reason. `tests/hub_property.rs` gets the hold as a new input, and no delivery is lost.
- The install order: `update.json`, the end of the core, the end of the watchdog, no live recorded child, `install`, the restart. Also with a turn that runs: its delivery is `pending` with no counted attempt. Also a recorded child that does not end: no install, and a restart in the old version.
- The restart process (section 6.4): no `child_processes` row, no watchdog entry, and a startup sweep leaves a stand-in process alive.
- Remote access (section 7.6), with the real handle `remote::RemoteAccess` and the real remote service on 127.0.0.1, on and starting (issue #604, `tests/update_service.rs`): `confirm_update(when_idle)` is refused, with no agent and with agents that work, and "Restart now" works; the rule follows a "Turn off"; the end of the work in `Waiting` gives `Confirm`; the status carries the ad-hoc fact.
- The event: `update://changed` goes out also after `Core::shutdown`.
- The phone side (with the real `RemoteService` on 127.0.0.1, issue #604): the install stops remote access with the reason "update" before `Core::shutdown`, in its own limit, also while a "Turn on" holds the lock of the changes; the remote rows of section 9.2; "Update the phone app too" only at a change of the minor version. The refusal of each update command from a phone is the test of phone design 5.1.
- `record.rs`: each row of section 7.4, a damaged file, and the wait for the lock.
- `store/copy.rs`: no copy for a new database; a copy at a change of the version with no migration; a copy before a migration; the content and the mode; a failure leaves the database at its old version; **a failure after migration 1 of 2, then a second start: no second copy, and the first copy still opens with the migrator of the earlier version**; older copies stay until a complete start; 30 days; Delete room deletes the copy before the room; a damaged copy and a copy without the last migration fail the check; a failed migration row gets no copy; the side files of a partial file go; a SQLite error text holds no path; the case of the review of PR #543 in section 8.3 and a complete start with no way back.
- The configuration: when `plugins.updater` exists, `requireSignedVersion` is true, it has no `dangerous…` key and no `allowDowngrades`, and it has one `https` endpoint. No updater permission is in `capabilities/`. `tests/architecture.rs`: only `update/source.rs` names the plugin.
- The UI: each text and button of section 9.2 from an `UpdateStatus`.

### 12.2 The fake update server (`src-tauri/tests/update_server.rs`)

The real plugin against an `axum` server on loopback. The test makes a new key at each run (the crate `minisign`, a dev-dependency) and gives the public key to the builder. No key is in the repository. A test build is a debug build, so the plugin permits `http`.

Cases: 404; 500; not JSON; no key for this package; the same version; an older version; a good package; one changed byte; another key; a signature with no version; an old package announced as a new one; the connection stops in the middle; no `Content-Length`; a body over the limit; a server that never answers; a redirect, as GitHub makes one; a `.deb` build with the target override sees the version and does not install. On macOS and Linux also a real install in a temporary folder (`executable_path`).

Issue U3 added: a pre-release of the installed version is no offer; the headers of a request (section 5.3); the rules of the addresses (section 3): the release rules refuse a loopback endpoint before a request, a package URL of another host or repository is no offer, a redirect to plain `http` on another host is refused before a connection, a redirect loop ends at 10; the configured endpoint follows the same rules; no endpoint and no configuration send no request; a download of a version that no check offered is refused; a build that cannot name its file never downloads or installs; the install refuses a package whose bytes changed after the download, and a package of another key, and the app does not change. The test makes its key with `minisign` (Ed25519, as `tauri signer`) and builds the macOS update file with `/usr/bin/tar`. A test that does not install sets an `executable_path` that does not exist, never the program of the tests (also on Windows: a path in the temporary folder).

The review of PR #542 added: a body with no end and no length stops at the size limit long before the time limit (the early stop); the "never answers" tests have an outer limit, so a build with no time limit fails and does not wait for ever; `install` refuses a build that cannot name its file also with a valid package of this system and a file that exists; a configuration that weakens a check sends no request; a macOS program path that is not absolute never downloads. The unit tests of `source.rs` add the placeholder rule, `check_config`, the default limits of `SourceSettings::for_this_app` and `https_only`; the tests of `place.rs` and of `process/platform/*` add each branch of "Other accounts" (section 6).

The follow-ups of 30 December 2026 added: a manifest of exactly `MAX_MANIFEST_BYTES` is an offer, and one byte more is a failed check, with `Content-Length` and without it, and a manifest with no length and no end stops at the limit (#571; the unit test of `source.rs` also gives a false `Content-Length` and compares the `User-Agent` with `Cargo.lock`); on macOS an "allow" entry for `everyone` on the program, its folder or a folder two levels up is a reason, and a "deny" entry, an entry that only reads, an entry for the user and no list are not (#572; a table test of the list rule runs on each Unix system); `list_copies` gives the base version of a copy with a base, `None` for a copy of `v0.1.0` and for a copy that cannot be read, and changes no file in `backups/` (#574). The review of PR #580 added: two endpoints follow the rule of the plugin (section 4); a check installs a crypto provider, and a unit test shows that `install_tls_provider` installs `ring` when no provider is installed and changes nothing when one is; a macOS list that cannot be read is a reason. A test build has `aws-lc-rs` too. The builds of the update smoke test (U8, section 12.3) have only `ring`, as a release build, so they run the install of the provider of a release build. But they make no TLS connection: the smoke test serves plain `http` on 127.0.0.1. The first TLS connection of a build with only `ring` comes in the proof of section 12.4 (owner step S4).

### 12.3 The update smoke test (`.github/workflows/update-smoke.yml`, started by hand)

On `macos-15`, `windows-2025` and `ubuntu-22.04`: build the app as 0.0.1 and 0.0.2 with a throwaway key made in the job (debug builds, `--config`), install 0.0.1, start it with a temporary data directory and the local server, and start the update. A debug build starts it with `AICHATROOMS_UPDATE_NOW=1`, because the test has no click. Check: the log has "the core is ready" with version 0.0.2, the old process and its watchdog are gone, and the data directory is the same. The workflow has no secret. The real key and the drafts are not used, so the smoke test does not depend on the tag rule.

Run it before each release that changes the updater, Tauri or the plugin.

As built by U8 (`scripts/update-smoke.mjs`, PR #603):

- The cases: `older` (0.0.0 is no offer), `badsig` (a signature of another key: no install, 0.0.1 runs on), `update` (the install and the restart; then 0.0.2 makes its own first check, finds no newer version, downloads nothing and still runs), `quit` (a quit during the install, section 7.2), and on Linux `deb` (the Debian package gets `OpenPage(DebPackage)`).
- The triggers: `workflow_dispatch` (`gh workflow run update-smoke.yml --ref <branch>`), which GitHub offers only when the file is on the default branch (`develop`), and a pull request that changes `.github/workflows/update-smoke.yml` or `scripts/update-smoke.mjs`. Before this PR merges, only such a pull request runs it.
- Windows: a runner of GitHub runs each step as an elevated administrator, with UAC off. The elevated installer then starts the new app with the token of the desktop shell and the environment of the user profile (`nsis_tauri_utils::RunAsUser`), so the new app gets no variable of the test. The test therefore uses `.dev-data/` of the checkout as its data directory: 0.0.1 gets it from `AICHATROOMS_DATA_DIR`, and 0.0.2 from the rule of a debug build. On such a runner 0.0.2 has no endpoint, so its first check is not tested.
- Not covered (decision of the coordinator, 30 December 2026): a Windows user with UAC on. That user is not elevated, and the installer then starts the new app with `ShellExecuteW` and the environment of the old app. The Windows step of the proof of section 12.4 (step 8) covers this path. That step did not run (owner decision of 1 January 2027, section 15), so this path is still not covered.
- Not covered: a quit through the menu or the window. On macOS the Quit menu item and a quit Apple event, and on Linux a close of the window, reach the hold through other paths than `SIGTERM` (section 7.2). On Windows the hold of a window close writes no log line, so the test cannot prove it.
- A part that a run did not test or cannot prove is a "NOT TESTED" or "NOT PROVEN" line, not a check. The last line of the script gives the count of the checks and of these parts, and in CI each part is also a notice of the job.

### 12.4 The proof before the release (a person)

`v0.2.0` is the first version with the updater. If its updater does not work, each user must install by hand again. So prove it before `v0.2.0` is public, with two pre-releases (decision D5):

1. Make the two pre-releases by the steps of section 10.1: a PR that raises the version to `0.2.0-rc.1` and adds the notes `docs/releases/0.2.0-rc.1.md`, the tag `v0.2.0-rc.1`, and a run from that tag; then the same for `0.2.0-rc.2`. A draft run from `develop` has no signature, so the proof uses these tags.
2. Approve the job `sign` for both (section 10.2), and publish both as pre-releases. `releases/latest` does not give them, so no user sees them. Their versions are older than `0.2.0`, so no app takes them after `0.2.0` is out (T3).
3. Install rc.1 from the browser, as a user does.
4. Start it with a throwaway data directory and the endpoint of rc.2. On macOS:

   ```sh
   open --env AICHATROOMS_DATA_DIR="$HOME/aichatrooms-update-test" \
     --env AICHATROOMS_UPDATE_ENDPOINT=https://github.com/adam-hanna/ai-chatrooms/releases/download/v0.2.0-rc.2/latest.json \
     "/Applications/AI Chatrooms.app"
   ```

   Windows (PowerShell) and Linux: set the two variables in the terminal, and start the app from it. On Windows, use a terminal that is not elevated (not "Run as administrator"), on an account with UAC on. From an elevated terminal the installer starts rc.2 with the environment of the user profile (section 12.3), so rc.2 gets no `AICHATROOMS_DATA_DIR`, opens the real data folder and changes its database for 0.2.0. The installed older version then cannot open that database. If this happens, put the database copy back by the steps of `site/install.md`, "When the new version does not work" (`#update-go-back`).
5. Make a room with one agent, and give it a task that takes some minutes. Click **Update and restart**.
6. Check: the question names the agent; "Restart when they finish" waits; the app starts again as rc.2; before you use the room, the log line "data directory" of the new start names the throwaway folder; the room goes on; the settings show rc.2; no process of rc.1 is left; the agent can still read its CLI login; a database copy for rc.2 exists.
7. Do it one time with "Restart now", and one time with the network off during the download.
8. Do steps 3 to 6 on macOS, on Windows and with the AppImage. The `.deb` must open the release page. An optional try on Windows: once, cancel the progress window of the installer (its **Cancel** button, else its close button), then start the app from the Start menu and see which version starts (rc.1 or rc.2) and if its rooms open. No test covers a cancel of the installer (section 7.2).
9. Write the result in `docs/drivers.md`. Then raise the version to `0.2.0`, make the release from its tag (section 10.1), and publish it. Delete the pre-releases.

The run from rc.1 to rc.2 is a true update between two published releases, with the real key and the real files of GitHub. So it gives the last line of "Done when" of #485, if the owner accepts it. Only the endpoint differs from a user's update.

The version text: `0.2.0-rc.N` built and passed the checks of each build job in the runs of both pre-releases (the NSIS installer, the `.deb`, the AppImage, the macOS app, the Android `.apk` and the iPhone `.ipa`). Not tried: an install of the `.deb` of `0.2.0-rc.N` over `0.2.0` (`dpkg` sorts `0.2.0-rc.N` after `0.2.0`).

**Result (1 January 2027): passed on macOS.** `docs/drivers.md`, "The update proof before `v0.2.0` (#485)", has the record. Steps 1 and 2: the runs 53086181571 (`v0.2.0-rc.1`) and 53097092922 (`v0.2.0-rc.2`) passed, and both pre-releases were published. `releases/latest` then still gave `v0.1.0`. The orchestrator agent pushed the tags, started the runs, gave the approvals and published the pre-releases, by the owner decision of 1 January 2027 (section 15). Steps 3 to 7 ran on one Mac (Apple silicon, macOS 27.2.1), in a room with one Claude Code agent and a Claude Code moderator: the network off during the download, "Restart when they finish", and "Restart now" after a new install of rc.1. The owner stated: "all three tries passed, macos alone is sufficient." The log of the throwaway data directory shows, for both restarts, the stop of the core, the install, the start of rc.2 in about 1 s with the same data directory, the database copy, a recovery with no reset and no failed delivery, and the resume of the same sessions. The log shows that no agent worked when the hold of "Restart when they finish" came on: the core stopped 2.02 s after the hold, and the waiting step (`run_waiting`) goes on only after two empty answers 2 s apart. So the wait of "Restart when they finish" for a running turn did not run in the proof; the turns before that try lasted about 7 s, not some minutes. Only the tests of `tests/update_service.rs` (for example `restart_when_they_finish_waits_for_two_empty_answers`, with a core that answers the hold from a script) cover that wait. Only the statement of the owner gives that the question names the agent and that the settings show rc.2. Step 8 ran on macOS only: the owner decided on 1 January 2027 that macOS alone is sufficient for `v0.2.0`. No person ran the tries on Windows or with the AppImage, or the `.deb`. Step 9: this record is written.

**Step 9 (1 January 2027): done.** The orchestrator agent did the release by the one-time delegation of the owner (section 15). The tag `v0.2.0` is on commit `e209d98f`, and each job of the release run 53188468156 passed at the first attempt. The release was published as the latest release at 21:05 UTC, and `releases/latest` gives `v0.2.0`. Its `latest.json` holds the version `0.2.0` and the three platforms. Then the agent deleted the two pre-releases; their tags stay. Before the publish, the owner decided ("accept") that the automated tests alone cover the wait of "Restart when they finish" for a running turn (section 15). So that wait stays not shown by a person. No person ran the update on Windows, with the AppImage or the `.deb`. `docs/drivers.md`, "The update proof before `v0.2.0` (#485)", "The release `v0.2.0` (1 January 2027)", has the record.

## 13. The signing keys: steps for the owner

Do this in your own terminal, with AI Chatrooms and each other tool that runs agents closed. No agent makes, reads or stores a key. Do not use the key of `vibe-code`.

Owner decisions of 31 December 2026: the owner keeps a copy of the update key file (S3, step 11) and the folder of the certificate (S6, step 4). The rule "No agent makes, reads or stores a key" applies to both: no agent reads, lists, copies, hashes or searches `~/aichatrooms-keys` or `~/aichatrooms-cert` (`AGENTS.md`, "Rules the code must keep").

**The update signing key (S3)**

Done by the owner on 31 December 2026: the key exists (steps 1 to 3), with two backups (step 4). The owner said that the backup test of step 10 passed. The orchestrator read these facts through the GitHub API on 31 December 2026:

- Step 5: the environment `release-signing` has the owner as the required reviewer, and only the tag rule `v*`.
- Step 6: an active tag ruleset on `refs/tags/v*` restricts creation, update and deletion, with one bypass actor, the owner.
- Steps 7 and 8: the repository has no secret. The environment holds `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (the API gives the names only; no agent can read a value). The repository variable `UPDATER_PUBKEY` holds the public key: one line of base64, 152 characters, no space and no line end.

The public key went to the key commit of U6 (step 9, PR #661). The owner changed step 11 (below).

1. Download `cargo-tauri-aarch64-apple-darwin.zip` of the release `tauri-cli-v2.13.0` from `https://github.com/tauri-apps/tauri/releases`. `shasum -a 256` of the file must give `222e3bf173cb79d80075dcabdc8df6c4def0776bdcd9229893cb410c64b635f4` (GitHub API, 29 December 2026). Unpack it to `~/aichatrooms-tools/cargo-tauri`. Do not use the CLI of a worktree.
2. Make a long new password in your password manager.
3. `mkdir -m 700 ~/aichatrooms-keys && ~/aichatrooms-tools/cargo-tauri signer generate -w ~/aichatrooms-keys/updater.key`. Type the password at the prompt.
4. Back up `updater.key` in two places that are not this computer, for example two USB drives in two places. Keep the password only in your password manager. **Never keep the key file and its password in the same place.**
5. On GitHub: **Settings**, **Environments**, **New environment**, `release-signing`. **Required reviewers:** add yourself (D4). **Deployment branches and tags:** "Selected branches and tags", and add only the tag rule `v*`.
6. **Settings**, **Rules**, **Rulesets**, **New tag ruleset**, target `v*`: restrict creations, updates and deletions, with only yourself in the bypass list.
7. Set the secrets and the variable. The second command asks for the password:

   ```sh
   gh secret set TAURI_SIGNING_PRIVATE_KEY --env release-signing --repo adam-hanna/ai-chatrooms < ~/aichatrooms-keys/updater.key
   gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --env release-signing --repo adam-hanna/ai-chatrooms
   gh variable set UPDATER_PUBKEY --repo adam-hanna/ai-chatrooms < ~/aichatrooms-keys/updater.key.pub
   ```

8. Check that `gh secret list --repo adam-hanna/ai-chatrooms` (the secrets of the repository) does **not** show them.
9. Send the text of `updater.key.pub` to the agent of issue U6. This text is public.
10. Test one backup: copy it to `~/aichatrooms-keys/restored.key`, then sign and check a test file (U6 adds the script):

    ```sh
    echo test > ~/aichatrooms-keys/test.txt
    ( read -rs 'pw?Key password: '; echo
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$pw" ~/aichatrooms-tools/cargo-tauri signer sign \
        -f ~/aichatrooms-keys/restored.key --app-version 0.0.0 ~/aichatrooms-keys/test.txt )
    node <a checkout>/scripts/verify-update-files.mjs --file ~/aichatrooms-keys/test.txt --version 0.0.0 --pubkey ~/aichatrooms-keys/updater.key.pub
    ```

    The last command must say that the signature is good. (The Tauri CLI does not ask for the password itself, so the subshell asks for it. A password on a command line is visible to each process of the computer.)
11. Delete `restored.key`, `test.txt` and `test.txt.sig`. Then delete `~/aichatrooms-keys`. The backups and the secrets stay.

    Owner decision of 31 December 2026: the owner keeps one copy of the update key file under the owner's own control. Its password is then its only protection (section 11, T4). The deletion of this step is the safer choice.

**The certificate of D10 (S6, only with D10)**

Done by the owner on 31 December 2026 (the local date of the owner; the certificate starts on 1 January 2027, UTC). The owner made the certificate (step 1). The owner said that a backup of `cert.p12` exists, and that its test gave the same SHA-1 as the certificate (step 2). These facts are the statement of the owner. The orchestrator read only the secret names of step 3 through the GitHub API on 31 December 2026 (the API gives the names only; no agent can read a value):

- Step 3: the environment `release-signing` holds `MACOS_CERT_P12` and `MACOS_CERT_PASSWORD`, both set on 1 January 2027, 01:37 UTC, beside the two `TAURI_SIGNING_*` secrets and the four `ANDROID_*` secrets. The repository has no secret.

The agent of #513 committed the `cert.pem` of step 4, byte for byte, as `src-tauri/macos-release-cert.pem`. `/usr/bin/openssl x509` of the committed file gives: subject and issuer `CN=AI Chatrooms Release Signing`; RSA 3072; valid from 1 January 2027, 01:34:49 GMT, to 27 December 2046, 01:34:49 GMT; Key Usage critical, Digital Signature; Extended Key Usage critical, Code Signing; exactly one Basic Constraints, critical, `CA:FALSE`.

- SHA-1: `6D:34:F2:E5:13:CC:AB:1A:F5:FD:09:51:69:9A:D5:63:82:EC:49:DB`
- SHA-256: `3A:FD:B2:C0:DB:C9:22:6F:6A:48:97:94:C5:C8:6A:C9:95:F1:93:3B:DF:A2:9F:40:35:C8:76:64:B1:7B:3E:0A`

`scripts/release-workflow.test.mjs` checks with Node alone that the committed file is one certificate with these extensions and these two fingerprints. So the secrets and the commit are now both there. The owner changed step 4 (below).

1. `mkdir -m 700 ~/aichatrooms-cert && cd ~/aichatrooms-cert` (when `mkdir` fails because the folder exists from an earlier try, delete that folder first), then:

   ```sh
   /usr/bin/openssl req -x509 -newkey rsa:3072 -nodes -keyout cert.key -out cert.pem -days 7300 \
     -subj "/CN=AI Chatrooms Release Signing" -addext "keyUsage=critical,digitalSignature" \
     -addext "extendedKeyUsage=critical,codeSigning" -addext "basicConstraints=critical,CA:false"
   /usr/bin/openssl pkcs12 -export -inkey cert.key -in cert.pem -out cert.p12 \
     -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1
   ```

   The second command asks for a new password: make it in your password manager. Use `/usr/bin/openssl` (the LibreSSL of macOS) by its full path, not the `openssl` of `PATH`: the OpenSSL 1.1.1 of Homebrew adds a second Basic Constraints extension (`CA:TRUE`), and the job `macos_sign` refuses that certificate. An agent ran the commands with LibreSSL 3.3.6 on throwaway files on 31 December 2026. The proof run of U10 runs them with `/usr/bin/openssl` of the macOS runner (section 10.2, "As built (U10)"); it does not test another `openssl` of the owner. Then check the certificate: `/usr/bin/openssl x509 -in cert.pem -noout -text | grep -A1 -E 'Basic Constraints|Extended Key Usage'` must show one `Basic Constraints` with `CA:FALSE`, and `Code Signing`.
2. Back up `cert.p12` as in step 4 above, apart from its password. Then test one backup: `/usr/bin/openssl pkcs12 -in <the backup>/cert.p12 -nokeys | /usr/bin/openssl x509 -noout -fingerprint -sha1` asks for the password and prints a SHA-1. It must be the same as the SHA-1 of `/usr/bin/openssl x509 -in cert.pem -noout -fingerprint -sha1`.
3. In `~/aichatrooms-cert`: `base64 -i cert.p12 | gh secret set MACOS_CERT_P12 --env release-signing --repo adam-hanna/ai-chatrooms`, then `gh secret set MACOS_CERT_PASSWORD --env release-signing --repo adam-hanna/ai-chatrooms`. Check that `gh secret list --repo adam-hanna/ai-chatrooms` (the secrets of the repository) does **not** show them, and that `gh secret list --env release-signing --repo adam-hanna/ai-chatrooms` shows both.
4. Send `cert.pem` (public) to the agent of U10. Then delete the folder `~/aichatrooms-cert` (`cert.key` in it has no password).

    Owner decision of 31 December 2026: the owner keeps the files of S6 on the owner's computer. The deletion of this step is the safer choice (section 11, T14). The rule "No agent makes, reads or stores a key" applies to that folder too.

The agent commits the `cert.pem` of step 4 as `src-tauri/macos-release-cert.pem`. The secrets of step 3 and the commit of step 4 go together: with only one of them, a release from a tag fails at the job `macos_sign` (section 10.2, "As built (U10)"). Both are there (above).

**At each release:** raise the version with a PR, push the tag `v<version>` on the merged commit, and start the run with `gh workflow run release.yml --ref v<version> -f draft_release=true` (section 10.1). When the run waits at `sign`, compare the workflow files (section 10.2), then open the run and click **Review deployments**, **Approve**. The run also waits at `macos_sign` (after the macOS build) and at `sign_apk`: approve them the same way.

## 14. Differences from vibe-code

| Subject | vibe-code | Here |
| --- | --- | --- |
| The question | Before the download. A turn that starts later is stopped | After the download, always. The hold is short |
| A turn in progress | Stop it | Stop it, or wait for its end |
| A failed install | Start the host again in the same process | Restart the app in the old version: the core cannot start two times in one process |
| The state | In the UI | In the core. The UI shows `UpdateStatus` |
| An old release announced as new | Not covered | `requireSignedVersion` |
| `linux-x86_64` in `latest.json` | The AppImage | No such key |
| The signing key | In the build jobs | In a job of its own with no checkout; only for tags |
| The restart of an AppImage | `restart()` | Our own start with a clean environment |
| The database | No copy | A copy at each change of the version |

## 15. Decisions for the owner

The owner decided each decision on 29 December 2026 (the comments of issue #485). D3, D6 and D9 came first. Then the owner accepted each other recommendation ("all yes"). The owner also ran step S1, and it passed: the macOS path is proven for an app in `/Applications` with the ad-hoc signature.

| # | Decision | Recommendation or answer | Why |
| --- | --- | --- | --- |
| D1 | macOS updates itself with the ad-hoc signature? | **Decided by the owner on 29 December 2026: yes** (S1 passed), with the checks of section 6.1. Else macOS opens the release page | The spike works. `/Applications` and the folder dialogs are not tested. With the ad-hoc signature, macOS probably asks for each folder and each keychain item again after each update. D10 removes the keychain questions, and by S5 (section 2.6) also the folder questions |
| D2 | What does the app offer after the download? | **Decided by the owner on 29 December 2026: always a question. When agents work: "Restart when they finish" (the first button) and "Restart now". With remote access on: only "Restart now" and "Later"** (section 7.6) | A stopped turn runs again and can do work two times. A restart with no click loses a text that the user types, and with remote access on it can leave a macOS question that blocks the phone |
| D3 | Where does the update signing key sign? | **Decided by the owner on 29 December 2026: a secret of a protected GitHub environment.** The jobs of section 10.2, only for tags `v*` | The owner's words: the key may be a GitHub secret. The protections of section 10.2 cost the owner nothing or one click |
| D4 | Must the owner approve each use of the keys (one click for each release)? | **Decided by the owner on 29 December 2026: yes**, with the comparison of the workflow files (section 10.2). As built, a release from a tag waits at each job of the environment: `macos_sign`, `sign` and `sign_apk` (three approvals) | It stops a run that the owner did not expect. It does not stop a tool that uses the owner's GitHub login |
| D5 | Two public pre-releases (`v0.2.0-rc.1`, `-rc.2`) for the proof? | **Decided by the owner on 29 December 2026: yes.** Delete them after it | It tests the true files, the true key and GitHub. The other way, a local server, does not test GitHub |
| D6 | The database copy: at each change of the version, one copy for each target version, older copies only after a complete start, 30 days, deleted with Delete room, and no start when the copy fails? | **Decided by the owner on 29 December 2026: yes.** The owner accepted the rule of the target version (the fix of the review) | It is the only way back after an update. The cost: disk space of at most one more database for 30 days, two after a failed start |
| D7 | The check is on by default, with no question at the first start? | **Decided by the owner on 29 December 2026: yes.** The documentation site (`site/`) and the settings say what it sends | It is one request with no identifier. The other way is a question at the first start |
| D8 | Where do the backups of the keys and their passwords go? | **Decided by the owner on 29 December 2026: each key file in two places that are not the computer; each password only in your password manager**, never in the same place as a key file. Owner decision of 31 December 2026: also one copy of the update key file under the owner's own control (section 13, S3, step 11) | A lost key ends the updates of each installed app. Only you can choose the places |
| D9 | May the process that starts the app again outlive the core (section 6.4)? | **Decided by the owner on 29 December 2026: yes**, only for the restart process of the updater, with the rules of section 6.4 and the text of U9 in `AGENTS.md` | No restart is possible without it |
| D10 | One self-made certificate signs each macOS release (section 6.5)? | **Decided by the owner on 29 December 2026: yes, from `v0.2.0`**, if U10 is ready in time. S5 (passed, 31 December 2026, section 2.6) shows that it also keeps the folder permissions. S6 is done (31 December 2026): the secrets are set and the certificate is committed (section 13) | The second spike shows that it keeps the keychain access after an update; the phone design needs that. The cost: a second secret with the same rules, and one more job. Gatekeeper still blocks the first start |

Note of 2026-12-30 on D6 (the reviews of PR #543): the app keeps a copy by its base and its content (section 8.3, rule 3), not by its target version alone. The cost: disk space of one more database (the way back) for at most 30 days after it was made; until a new version starts completely, one more database for each failed start of a new version; when no copy can be chosen as the way back (the user deleted it, a copy cannot be read, or the copies have no common state), the other copies stay until they are 30 days old. The text of D6, "two after a failed start", is thus not exact. Until a new version starts completely, each failed start of a new target version adds one database, and each cycle of a failed start of the new version and a complete start of the old version adds one more database for the same target (after `v0.1.0`: each cycle in which `v0.1.0` changed the database; a copy with the same bytes is not kept). A complete start of the old version deletes none of them. They go at the first complete start of a new version, which leaves one copy unless the keep rule cannot choose (section 8.3, rule 3), or after 30 days.

Owner decisions of 1 January 2027 (owner step S4, section 12.4):

- **macOS alone is sufficient for `v0.2.0`.** The owner statement after the tries on macOS: "all three tries passed, macos alone is sufficient." So step 8 of section 12.4 ran on macOS only. The tries on Windows and with the AppImage, and the `.deb` that must open the release page, did not run. No person ran an update of the Windows or the Linux build between two published releases. The update on Windows and with the AppImage stays a preview, as these packages are.
- **A one-time delegation for `v0.2.0-rc.1` and `v0.2.0-rc.2`.** The owner delegated to the orchestrator agent the push of the two tags, the start of the two runs, the three approvals of each run in the environment `release-signing` (D4), and the publish of the two drafts as pre-releases. Before the first approval, the agent checked that the tree of the tag `v0.2.0-rc.1` is the tree of the head of the proof run 53074494258 (throwaway keys; each job passed), that each commit since `v0.1.0` on the paths of the compare command of section 10.2 is the merge of a PR, and that `v0.2.0-rc.2` differs from `v0.2.0-rc.1` in six files only (five version files and `docs/releases/0.2.0-rc.2.md`).
- **A one-time delegation for the release `v0.2.0`** (decided after the proof, on the same day). The owner was asked who does these steps: merge `develop` into `main`, push the tag `v0.2.0`, start the release run, give its three approvals in the environment `release-signing`, publish it as the latest release, and delete the two pre-releases. The answer of the owner: "You do all of it". So the orchestrator agent does each of these steps for `v0.2.0`. Before the approvals, the agent checks that the tag `v0.2.0` differs from `v0.2.0-rc.2` only in the version files and in documents, with no change in a path of the compare command of section 10.2. If the compare finds a change in one of these paths, the agent gives no approval and asks the owner. The plan for the other steps of the release (`AGENTS.md`, "Current state", steps 2, 6 and 8), as written before the release (the next item has the record): step 2, the agent deletes an old draft of the same version, if one exists. Step 6: the owner ran the build `0.2.0-rc.2` on macOS in the proof of 1 January 2027, after the update. Before the approvals, the agent checks that `0.2.0` differs from it only in the version files and documents (the check above). The agent told the owner on 1 January 2027 that no person installs the Windows preview of `0.2.0` by hand on Windows 11 before the publish, unless the owner says that they do it; this is the plan of the agent, not a decision of the owner. The Windows job of the release run installs and starts the preview on the runner. The agent starts the update smoke test (`update-smoke.yml`) on `develop` before the publish. Step 8: the agent checks the deploy of the workflow "Pages".
- **The release `v0.2.0` as done (1 January 2027).** The orchestrator agent did each step by the delegation above. Step 2: no older draft of `v0.2.0` existed. Steps 3 and 4: the tag `v0.2.0` on `e209d98f` (the head of `develop` after PR #676), and the release run 53188468156. Before the approvals, `git diff v0.2.0-rc.2 v0.2.0` on the paths of the compare command of section 10.2 was empty; the whole diff was 14 files, the five version files and nine documents. Then the three approvals, and each job passed at the first attempt. Step 6: the update smoke test passed on macOS, Windows and Linux on `develop` at the version commit `de32ca73` (run 53187602007, 19:25 to 19:37 UTC, before the tag and the approvals), and again on PR #677. No person looked by eye at the build `0.2.0` itself: the owner ran the build `0.2.0-rc.2` on macOS in the proof. No person installed the Windows preview of `0.2.0` by hand on Windows 11: the agent told the owner, and the owner did not ask to do it. Step 7: PR #677 (merge commit `bfb8307c`), after its CI passed, with the three required checks. Step 8: the run 53199425786 of the workflow "Pages" passed. Step 9: the publish as the latest release (21:05 UTC), then the delete of the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2`; their tags stay.
- **The wait of "Restart when they finish": accept** (1 January 2027, before the publish). The proof did not show that "Restart when they finish" waits for a running turn (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)", "Not done, and the limits"). The orchestrator agent asked the owner to try the wait again with a task of some minutes, or to accept the automated tests alone. The owner answered "accept". So for `v0.2.0` only the tests of `tests/update_service.rs` cover that wait, and it stays not shown by a person.
- **The rule does not change.** The two delegations are one-time decisions. D4 and the rules of section 10.2 stay: only the owner pushes a tag and approves the jobs, and the owner decides each publish. Each later release needs a new word of the owner. The two delegations are an example of the limit of section 10.2: a tool with the owner's GitHub login can push a tag and approve a deployment.

## 16. The issues

These are drafts. They are not on GitHub. Common rules for each issue:

- The common rules of `docs/design-m4-issues.md` apply, with this document in the place of `docs/design-m4.md`.
- Edit only the files in "Owns". List each other file at the top of the PR description.
- No test uses the real key, the real endpoint or the real data directory. No agent makes the real key. Known exception from the key commit of U6 (PR #661): a release build checks the real endpoint 10 s after "the core is ready". The Linux release smoke test can keep the app open longer than that, so it can send one `GET` of `latest.json` to the real endpoint for each start that stays open more than 10 s after ready (two starts on the runner, more in the container runs). Until the publish of `v0.2.0` (1 January 2027) the answer was a 404: two log lines (a warning of the source and an info line of the service), and the test did not fail. From then on the endpoint gives the `latest.json` of the latest release. A build of the same or a later version gets no offer and writes no log line of the check, and the test does not fail. A release build never downloads with no click, so the test installs nothing.
- At most three coding issues run at the same time.
- **U1 merges before the wave 0 of the phone design** (its issues 0.1, 0.2 and 0.3). U1 and these issues edit the same glue files (`Cargo.toml`, `Cargo.lock`, `lib.rs`, `model/**`, `src/bindings/**`, `command_list.rs`, `commands.rs`, `events.rs`, `src/core/**`, `src/state/**`), so they do not run at the same time (`docs/design-phone-issues.md`). The later updater issues also edit `state.rs`, `release.yml` and the settings page: the orchestrator orders them with the phone issues.
- The PR says "Part of #485". Only the last one closes it. After the publish of `v0.2.0`, with the agreement of the owner, the epic #485 was closed on 1 January 2027, and the milestone `v0.2.0` is closed (83 closed items, none open).

| Wave | Issue | Size | Depends on | Risk |
| --- | --- | --- | --- | --- |
| 0 | S1 owner step: the macOS spike by hand (done, passed, 29 December 2026) | - | - | - |
| 0 | S2 owner step: the open decisions of section 15 (done, 29 December 2026) | - | - | - |
| 0 | S5 owner step: the certificate and the folder permissions (done, passed, 31 December 2026; section 2.6) | - | - | - |
| 1 | U1 contracts, settings, stubs | M | S2 | |
| 2 | U2 the database copy | M | U1 | High: user data |
| 2 | U3 the plugin, the place, the fake server | M | U1, S1 | High |
| 2 | U4 the hold | M | U1 | High: the hub |
| 3 | U5 the state machine and the install | L | U2, U3, U4 | High |
| 3 | U6 the release workflow and the scripts | M | U1 | High: the key |
| 3 | U7 the UI | M | U1 | |
| 4 | S3 owner step: the key (section 13), then the key commit of U6 (both done, 31 December 2026; the key commit is PR #661) | - | U6 | - |
| 4 | U8 the update smoke test | M | U5, U6 | |
| 4 | U10 the fixed macOS certificate (only with D10) | M | U6, S5 | High: a second key |
| 4 | S6 owner step: the certificate (done, 31 December 2026; section 13), then the certificate commit of U10 (closes #513) | - | U10 | - |
| 5 | U9 the documents | S | U5, U7 | |
| 5 | S4 owner step: the proof (section 12.4) (done on macOS, passed, 1 January 2027; Windows and Linux did not run, owner decision of 1 January 2027, section 15). Then the release `v0.2.0`, published on 1 January 2027 (section 12.4, step 9) | - | all | - |

### U1 Contracts, settings and stubs

- **Goal.** The types, commands and events of section 4, with stubs, so that the other issues own separate files.
- **Read first.** Sections 3, 4, 5.2, 7.1, 7.4 and 8.3; `AGENTS.md`, "Parallel work".
- **Contract.** Each type of 4.1 with its binding, also `DataInfo.copies` and `DatabaseCopy`; the traits of 4; `HubCommand::SetUpdateHold`, `HoldReason::AppUpdate` and `UpdateHold`; the signatures `ProcessManager::end_watchdog`, `platform::can_write` and `platform::start_app_image`; `store::copy`. A stub returns `NotImplemented`.
- **Build.** The key `settings.updates` for real. The dependency `tauri-plugin-updater ~2.14.1`, with no permission for the webview. **No `plugins.updater` in `tauri.conf.json`** (section 3): the plugin is not registered, and the status says that the build is not configured. Each command of 4.2 and the event.
- **Owns.** `src-tauri/Cargo.toml`, `Cargo.lock`, `lib.rs`, `update/mod.rs` (the types), `model/**`, `src/bindings/**`, `command_list.rs`, `commands.rs`, `commands/update.rs`, `commands/data.rs` (the stub of `delete_database_copies`), `events.rs`, `state.rs` (`UpdateHold`), `store/settings.rs`, `store/mod.rs` (the module line), the signatures in `hub/mod.rs`, `hub/actor.rs`, `process/manager.rs` and `process/platform*`, `src/core/**`, `src/state/**`, `src/features/members/memberText.ts` (the text of the hold). Built in PR #537, which also made: the module lines and the empty files `update/source.rs` and `update/place.rs`, the stub file `store/copy.rs`, `UpdateHold` in the test apps of `tests/ipc.rs` and `tests/agent_view.rs`, the stub lists of `tests/m1_scenario.rs`, and the action `deleteDatabaseCopies` of the UI state.
- **Acceptance.** `pnpm check` and `pnpm bundle` pass, and CI on each system. The app sends no request. A test proves that `capabilities/` has no updater permission.
- **Wave 1, size M. Live: no.**

### U2 The database copy

- **Goal.** Section 8.
- **Read first.** Sections 7.5 and 8; `docs/design-m4.md`, sections 8.3 and 9; the module documentation of `store/mod.rs`.
- **Build.** `store/copy.rs` and its call in `Store::open_with_clock` before the migrator; the key `app.lastStartedVersion` at `core://ready`; the startup error; the removal rules of 8.3; `delete_database_copies`; `DataInfo.copies` in `get_data_info`; the list, the size and "Delete" in the group "Data"; the order in Delete room.
- **Owns.** `store/copy.rs`, `store/mod.rs`, `error.rs`, `commands/data.rs`, `state.rs` (the key at ready), `src/features/settings/DataGroup.tsx` and its test, the text of the Delete room dialog, `src/App.tsx` (one line: the prop `onDeleteCopies: actions.deleteDatabaseCopies` of `DataGroup`), and `tests/m1_scenario.rs` (only `STUBS_UPD_U2`: make it `&[]`).
- **Ready from U1.** `CoreActions.deleteDatabaseCopies` calls the command and then reads `dataInfo` again, also after an error, so U2 does not edit `src/state/**`. The stub test of `delete_database_copies` is only in `store/copy.rs` (`each_function_is_a_stub_until_u2`): replace it with the tests of 12.1. `tests/ipc.rs` expects only `startup` from `delete_database_copies` when the start failed, so U2 does not edit it. `get_data_info` gives `copies: []` until U2 fills it from `list_copies`.
- **Order.** U7 also owns `src/App.tsx`. U2 merges before U7 starts, or U7 merges `develop` after U2 and keeps the line.
- **Acceptance.** The tests of `store/copy.rs` in 12.1, with the case of migration 1 of 2. A test with the database of the migrations of `v0.1.0` and one added test migration. A full disk is simulated with an error of the copy step. The file is private on Windows too.
- **Wave 2, size M, high risk. Live: no.**

### U3 The plugin, the place and the fake update server

- **Goal.** Sections 3, 5.3 and 6, and the test server.
- **Read first.** Sections 2, 3, 6 and 12.2; the source of `tauri-plugin-updater` 2.14.1 (`updater.rs`); `update.rs` of `vibe-code`; the result of S1.
- **Build.** `update/source.rs` with the time and size limits and the endpoint variable; `update/place.rs` with the checks of section 6.1 as S1 chose them; `platform::can_write` and `platform::start_app_image`; `tests/update_server.rs`.
- **Ready from U1.** `update/mod.rs` declares `pub mod place;` and `pub mod source;`, so U3 does not edit it (U5 owns it). U3 gives `source::plugin()` (section 4, "Who registers the plugin"); U5 adds the line in `lib.rs`. Copy the rule of the test `update::tests::only_the_source_names_the_updater_plugin` into `tests/architecture.rs`; U5 deletes the test in `update/mod.rs`. The plugin has the features `rustls-tls` and `system-proxy`, not `zip` (section 10.1 ships bare files); change that only with a reason in the PR. By the feature unification, `system-proxy` also applies to the `reqwest` of the tests: a test that sends to a local server sets `no_proxy` on its own client.
- **Owns.** `update/source.rs`, `update/place.rs`, `process/platform.rs`, `process/platform/unix.rs`, `process/platform/windows.rs` (the functions of this issue), `tests/update_server.rs`, `tests/architecture.rs`, `Cargo.toml` and `Cargo.lock` (the dev-dependency `minisign`).
- **Acceptance.** Each case of 12.2 and each row of section 6. A test of `start_app_image` with a stand-in program: no variable of the image and no descriptor from 3 up reaches it. A test that the checks of section 6.1 change no file of a bundle. `unsafe` only in `process/platform*`. If S1 failed, the macOS rows give `OpenPage`.
- **Wave 2, size M, high risk. Live: no.**

### U4 The hold on new work

- **Goal.** Section 7.1.
- **Read first.** Section 7.1; `docs/design-m2.md`, sections 5.5, 5.6 and 6.2; `docs/design-m4.md`, section 7.4; `docs/design-m5.md`, sections 4.3 and 16.
- **Build.** The flag, the answer with the `in_turn` rows, the rule in `claim_gate`, the claim of urgent messages, the refusals of the paths of 7.1, the gate time limit during the hold, the wake at "off", `recover` for the new reason, and the supervisor side of the new reason.
- **Ready from U1.** The arm `SetUpdateHold` in `hub/actor.rs` answers `NotImplemented`, and `hold_claim` has `AppUpdate` with no action. Empty `STUBS_UPD_U4` in `tests/m1_scenario.rs`. The test apps manage an `UpdateHold`, so a command can read `State<'_, UpdateHold>` with no edit of `tests/ipc.rs`. Section 7.1 says which commands read the flag and which paths the hub refuses by its own flag: Start room, Resume room, Reopen room and Add agent are refused in the hub, not in `commands/lifecycle.rs` or `commands/rooms.rs`.
- **Owns.** `tests/m1_scenario.rs` (only `STUBS_UPD_U4`), `hub/actor.rs`, `hub/guardrails.rs`, `hub/members.rs`, `hub/lifecycle.rs`, `hub/control.rs`, `hub/moderation.rs` (the time limit), `hub/mod.rs`, `commands/context.rs` and `commands/members.rs` (the refusals), `bus_mcp/**` (the refusal of the two moderator tools), `supervisor/machine/**` (only where a match on `HoldReason` needs it), `tests/hub_property.rs`.
- **Acceptance.** The hold tests of 12.1. A moderator with a gate item is held too. The state machine tests with 200 000 cases pass one time locally.
- **Wave 2, size M, high risk. Live: no.**
- **Built (U4).** The hub tests are in `hub/hold.rs`, the command tests in `tests/update_hold.rs`, the tool test in `bus_mcp/control.rs`, and the property test has the operation `Op2::Hold` with a fixed case. The contract changes are in section 7.1: `HubError::AppUpdating` and `UPDATE_HOLD_TEXT`, `ClaimFacts::update_hold`, `start_fresh` in the commands that read the flag, Reopen with Start room, the order "closed room, then hold" in `claim_gate`, the parked gate items, the wake of a paused room at "off", and (review of PR #545) `HubStart` with `spawn_hub_with_start`, the room switch in the table, and no closed room in the answer. The core test with the real supervisor and `FakeProvider` is in `tests/update_hold.rs`. The tests of the first start after an update and of a room with no moderator during the hold are in `tests/update_hold.rs` too (module `start`): they start the hub task through `spawn_hub_with_start` with both values of `after_update`, and make the room with no moderator with SQL on their own connection, which `tests/architecture.rs` permits only outside `src/`.

### U5 The state machine and the install

- **Goal.** Sections 5.1, 5.2, 6.4, 7.2, 7.3 and 7.4.
- **Read first.** Sections 4 to 7; `docs/design.md`, sections 4.4 and 4.5; `instance.rs`; `lib.rs`; `process/watchdog.rs`.
- **Build.** `UpdateService`, `record.rs`, the real `AppLife`, the stop of remote access with the reason "update" before `Core::shutdown` and the remote rule of section 7.6 (PR #600 and issue #604 connect the real remote access; section 7.6, "The owner of the connection"), `end_watchdog` and the check for live recorded children, the wait for the lock, the restart of each package by the rules of 6.4, the window to the front, the flush of the log on Windows, `AICHATROOMS_UPDATE_NOW` in debug builds only.
- **Owns.** `update/mod.rs`, `update/record.rs`, `commands/update.rs`, `lib.rs`, `state.rs`, `instance.rs`, `process/manager.rs`, `process/watchdog.rs` (`end_watchdog`), `tests/update_service.rs`, `tests/ipc.rs` (the update tests), `tests/process_cleanup.rs` (remove `UPDATER_STUB_U5`), `tests/m1_scenario.rs` (only `STUBS_UPD_U5`).
- **Notes from the review of U1 (PR #537).**
  - The service holds a lock for each write of `settings.updates`: `set_update_settings` and `skip_update`. Read, change and write under that lock, and emit the state of the service, not an `idle` status. Today `set_update_settings` reads and writes in two store calls and emits `UpdateStatus::idle`: two fast clicks can emit in the other order, and after U5 an idle status would clear an offer in the UI.
  - `skip_update(version)` accepts only the version of the current offer. Refuse each other version.
  - `get_update_status` gives the status from the memory of the service, and never fails.
  - The IPC tests `each_command_rejects_with_startup_when_the_startup_failed` and `only_the_main_window_can_call_an_app_command` call each update command with valid arguments (`UPDATE_COMMANDS_WITHOUT_CORE`). When `open_release_page` and `check_for_update` are real, these tests must not open a browser or send a request: give the test app a stand-in, as `Reveal` does for the opener. Then change `assert_update_answer_without_core` and `the_update_commands_give_the_status_the_switch_and_the_stubs`: they expect `internal` from each stub.
- **Notes from the review of U3 (PR #542).**
  - Call `PluginSource::install` on a blocking thread (`spawn_blocking`), never on the main thread: the administrator path of the macOS plugin runs a closure on the main thread and waits for it.
  - Give `start_app_image` the same path as the install: `source.settings().executable_path`. It refuses a file that another account can change (section 6, "Other accounts").
  - Ask `place::action` again just before `install` (section 6, first paragraph): the rule of "Other accounts" can change between the check and the install.
- **Notes from the review of U4 (PR #545).**
  - The first start after an update: start the hub with `spawn_hub_with_start(..., HubStart { after_update: true })` (section 7.1, "The first start after an update"). Set it from `update.json` before the core opens the database: `true` only at the first start after an install of this app. Each other start uses `HubStart::default()`. U4 tests the hub side of both values (`tests/update_hold.rs`, module `start`). Test that U5 gives `true` only at the first start after an install.
  - Before `Installing` (rows 9 and 11), do not act on one empty answer of `SetUpdateHold`. Ask a second time about 2 s after the first empty answer, and go on only when both are empty. A command that read `UpdateHold` just before the service set it (`retry_member`, `start_fresh`, `compact_member`, `restart_member` go straight to the supervisor) can start its work after the first answer, and other short steps can fall between two writes of the status.
  - After a failed "off" (`SetUpdateHold { on: false }` answers an error), the flag of the hub is already off, but the wakes wait. Send "off" again until it answers `Ok`; a second "off" sends the wakes that the first one could not send.
  - One answer costs one read of the rooms and two reads for each room that is not closed. A call every 2 s is acceptable; do not ask more often.
- **Acceptance.** The service, order, restart-process and record tests of 12.1. With the switch off, a test counts zero requests at the server of U3. A cancel works in each state that permits it. No path leaves the hold on without an install.
- **Built (PR #579).** The contracts that U5 added are in section 4.3. The additions to the types of section 4.1 for the UI (U7): `UpdateOffer.path`, `UpdateStatus.system` (`UpdateSystem`) and `UpdatePhase::Broken { text, previous_app }`; the row `UnknownPackage` of section 9.2. `update.json` got the key `seen` (section 7.4). `skip_update` does not wait for the core; with no core it answers `unavailable`. The review of PR #579 added: the list of `Confirm` read again each 2 s, the order of row 10, no exit during the install (section 7.2), the read of `update.json` under the lock, and the log rule of section 4.3. Issue #585 added the end of row 7 after 5 failed reads and tests for five rules of the review. Not verified: a real install, a real restart, a quit during the install, and the Windows and AppImage paths (each needs a release build; U8 and the proof of section 12.4).
- **Remote access (issue #604).** Phone issue 2.2 (PR #596) gave the UI the state of remote access. Issue #604 owns the connection to the update service (section 7.6, "The owner of the connection"): the real handle with no stand-in, `UpdateStatus.ad_hoc_signature`, and the state `unknown` of the dialog (section 9.2).
- **Wave 3, size L, high risk. Live: no.** For a smaller first version, "Restart when they finish" (rows 9, 11 and 12) can be a PR of its own.

### U6 The release workflow and the scripts

- **Goal.** Section 10.
- **Read first.** Sections 10, 11 and 13; the head of `release.yml`; `scripts/release-linux.mjs` (the checked downloads). **U6 builds on the workflow of PR #503** (issue #497): no tag trigger, a run by hand from the tag, and the first job `version`. Read its diff (`gh pr diff 503 --repo adam-hanna/ai-chatrooms`).
- **Build.** An output `version` of the job `version`, which the job `sign` checks against its pattern; in a run from a tag, the job `version` also refuses a version outside the pattern `MAJOR.MINOR.PATCH` with an optional `-rc.N`; the update file of macOS; the notes file; the check of `UPDATER_PUBKEY`; `scripts/write-latest-json.mjs` and `scripts/verify-update-files.mjs` with their tests; the pre-release rule; the jobs `sign` and `verify` and the conditions of `attest` and `release`. After S3, in one small commit: `plugins.updater` with the public key of the owner in `tauri.conf.json`, and the configuration test of 12.1 on it.
- **Owns.** `.github/workflows/release.yml`, `scripts/write-latest-json.mjs`, `scripts/verify-update-files.mjs` and their tests, `docs/releases/**`, `tauri.conf.json` (`plugins.updater` only).
- **Acceptance.** **Before the merge, one run on the branch signs the three update files with a throwaway key made in the job, with no environment, and runs `write-latest-json` and `verify` on them.** This run uses the steps of `sign` with the throwaway key in place of the secrets. A run from the branch with `draft_release` off passes, and no signature is made. The verify script refuses: a changed file, another key, no version, a wrong version, a fourth platform key, a URL of another repository, a changed `pubkey`. No step but one names a secret of the key, no `run:` script of `sign` has `${{ needs.`, and each action of `sign` is pinned by its commit hash.
- **Wave 3, size M, high risk. Live: no.**
- **Built (U6).** The jobs `version` (outputs `version` and `sign`), `sign`, `sign_proof`, `verify`, and the conditions of `attest` and `release`; the macOS update file in the job `macos`; the pre-release rule and the update line of the draft text; the two scripts with their tests in `scripts/`; the notes `docs/releases/0.2.0.md`, with only the changes that are merged (the PR that completes the updater UI, or the release PR, adds the updater to them). The details are in sections 10.1, 10.2 and 10.5 ("As built (U6)"). The tests of `scripts/` run in Vitest: `vite.config.ts` includes `scripts/**/*.test.mjs` (one line outside "Owns"). **The key commit (PR #661, 31 December 2026, after owner step S3):** `plugins.updater` of section 3 in `tauri.conf.json`, with the public key of the owner (key ID `72290AAE2A1FB032`), the same text as the repository variable `UPDATER_PUBKEY`. `verify-update-files.mjs --check-config --version 0.2.0` now prints `configured` with that variable, so a run from a tag `v0.2.0` (or `v0.2.0-rc.N`) with `draft_release` on gets the output `sign` true. The configuration test of 12.1 (`update::tests::the_updater_configuration_keeps_the_rules_of_section_3`) now runs on this block, and a `tauri.conf.json` with no `plugins.updater` fails it. The block must have exactly the keys of section 3, with `windows` exactly `{ "installMode": "passive" }`, `requireSignedVersion` true, exactly the endpoint of section 3, no `dangerous…` or downgrade key at any depth, and no `bundle.createUpdaterArtifacts`. The test decodes the public key and compares its key ID with `72290AAE2A1FB032`, so a bad edit of the key fails on the PR. Each configuration file that Tauri can merge into a build (`tauri.<name>.conf.json`, `.json5`, `Tauri.<name>.toml`, also `tauri.notices.conf.json`) must not name `plugins`, the updater or a key that weakens it (in its text, and in a JSON file also in its parsed key names). `update::tests::the_rules_of_section_3_refuse_each_weaker_block` and `update::tests::the_key_id_and_the_merged_files_are_checked` change the block and the files in memory for each of these rules. A changed character in the 32 bytes of the key itself keeps the key ID: the job `version` of a run from a tag finds it (the comparison with `UPDATER_PUBKEY`). A release build now registers the plugin and checks the endpoint of section 3. A debug build with no `AICHATROOMS_UPDATE_ENDPOINT` registers the plugin too, but its source has no endpoint (section 3), so it still shows "Updates are not set up in this build." and sends no request. The proof run (`signing_proof`) does not read this key: `sign_proof` signs with its throwaway key, and `verify` checks with the throwaway public key (section 10.2). The acceptance run on the branch (`signing_proof`) needs a person to start it.

### U7 The UI

- **Goal.** Section 9.
- **Read first.** Sections 4.1, 4.2, 5.2 and 9; `docs/design-m4.md`, section 14.
- **Build.** The sidebar line, the dialog with the remote rows and "Update the phone app too", the group "Updates", the result line, and the page of `Installing` and `Broken`.
- **Owns.** `src/features/update/**`, `src/features/settings/UpdatesGroup.tsx`, `SettingsPage.tsx` (one group), `src/features/sidebar/**` (one line), `src/App.tsx` (keep the line of U2), `src/state/controller.ts` (only the reads below).
- **Ready from U1.** `UiState.update`, `onUpdateChanged` and the wrappers of `src/core/commands.ts`. The controller reads `get_update_status` one time, after `app_info`. **Add the read to `resync` and `reload`** too: after a failed read `state.update` stays `null` until the next event, and a build with no `plugins.updater` sends no event.
- **Acceptance.** Each row of 9.2 has a test. Keyboard and focus work as in the other dialogs. No inline style, no `window.confirm`. `pnpm bundle` passes.
- **Wave 3, size M. Live: no.**
- **Built (PR #578).** `src/features/update/`: the logic in `updateText.ts`, the dialog, the sidebar line, the line after a restart, the page of `Installing` and `Broken`; `src/features/settings/UpdatesGroup.tsx`. The facts that the bindings of `develop` do not hold yet are in one adapter, `src/features/update/facts.ts`: `UpdateStatus.system`, `UpdateOffer.path` and `Broken.previousApp` of U5 (stand-in types that read the field when the core sends it; else a guess of the system from the user agent, and no path), and remote access and the ad-hoc signature of phone issue 2.2 (off). After the merge of U5, delete the guesses and read the fields. The controller reads `get_update_status` at the start, at each resync and at `reload` while it is `null`, and never on a phone. The merge of U5 (PR #579) deleted the guesses of `system`, `path` and `previousApp`: `facts.ts` reads the fields. The facts of phone issue 2.2 stay guesses (`TODO(phone 2.2)`).

### U8 The update smoke test

- **Goal.** Section 12.3.
- **Read first.** Section 12.3; `spikes/updater/run.mjs`; the three `scripts/release-smoke*.mjs`.
- **Owns.** `.github/workflows/update-smoke.yml`, `scripts/update-smoke.mjs`, `package.json` (one script line).
- **Acceptance.** One passing run on each system. The PR gives the links. The script stops only processes that it started. The workflow has no secret. Do not delete `spikes/updater/`: U10 and S5 use it.
- **Wave 4, size M. Live: no.**

### U9 The documents

- **Goal.** The documentation site (`site/`; the README keeps no text for users, PR #539): the update steps of `site/install.md` (with the ways back of 7.5 and 8.4) and what a check sends (`site/reference/settings.md` and `site/reference/data-and-privacy.md`), the PRD marks "not built yet", `docs/windows.md`, `docs/design-m4.md`, section 11.4, and `AGENTS.md`: the layout, the test variables, the release steps, the rule "only `update/source.rs` sends a request", and this sentence after the rule "Child processes die with the core": "Exception (owner decision D9 of `docs/design-updater.md`, section 6.4): the process that starts the app again after an update (macOS `open`, the Windows installer, the app after a failed Windows install, the new AppImage) outlives the core. It starts only after `Core::shutdown` and the end of the watchdog, it has no record, and the startup sweep does not stop it." Also this sentence after the rule "Each child process starts and stops through `process/`": "Exception (orchestrator, review of PR #542; the owner has not decided it yet): after a successful macOS install, `tauri-plugin-updater` 2.14.1 runs `touch <bundle>` with `std::process::Command`, from `PATH`, with the environment of the app and no input from a download (`docs/design-updater.md`, section 6.1)."
- **Owns.** These files, and the removal of `spikes/updater/` after S5 and U10 (section 2 keeps the results).
- **Acceptance.** No document and no page of the site says that the app has no updater (for example "No automatic update" in `site/reference/limits-and-troubleshooting.md`). The site says that `v0.1.0` must be replaced by hand one time.
- **Wave 5, size S. Live: no.**
- **Built (U9), but the removal of `spikes/updater/`** (S5 and the certificate commit are done: the removal can now be done, in a separate small PR). The site: `site/install.md`, "Updates" (the steps, the packages that update themselves, the switch, the database copy, and the way back of 7.5 and 8.4), `site/reference/settings.md` (the groups "Data" and "Updates"), `site/reference/data-and-privacy.md` ("The update check", `backups/` and `update.json`), `site/reference/limits-and-troubleshooting.md` and one sentence on the copies in `site/guide/templates-export-delete.md`; the README links to the site and says that `v0.1.0` must be replaced by hand. The PRD marks, `docs/windows.md` ("The in-app updater"), `docs/design-m4.md`, sections 11.4 and 11.5, and `AGENTS.md`: the state of #485, the release steps of a release from a tag, the layout, the test variables, the rule of the requests, and both exceptions above. The release steps describe the workflow of PR #575 (U6).

### U10 The fixed macOS certificate (only with D10)

- **Goal.** Section 6.5 and the job `macos_sign` of section 10.2.
- **Read first.** Sections 2.5, 2.6, 6.5, 10.2 and 11 (T14); `spikes/updater/run.mjs` (`cert`).
- **Build.** `--cert` for `run.mjs manual` (for S5); the jobs `macos_sign` and `macos_verify`; the change of `sign` to take the macOS update file of `macos_sign`; a check in `verify` that the designated requirement of the app names the certificate of the commit (`src-tauri/macos-release-cert.pem`, public).
- **Owns.** `.github/workflows/release.yml`, `src-tauri/macos-release-cert.pem`, `spikes/updater/run.mjs`, `scripts/release-smoke*.mjs` (only to start the signed app).
- **Acceptance.** Before the merge, one run on the branch signs with a throwaway certificate made in the job, with no environment, and shows the same designated requirement for two builds. The rules 1 to 6 of the job `sign` hold for `macos_sign`. The keychain of the job is deleted in each case, also after a failure.
- **Built (U10), with the certificate commit (closes #513).** `run.mjs manual --cert` (section 2.6); the jobs `macos_sign`, `macos_sign_proof` and `macos_verify`; the macOS files of `macos_sign` in `sign`, `verify`, `attest` and `release`; the text of the draft for a certificate signature; `site/install.md`. The details and the differences from this entry are in section 10.2, "As built (U10)": the names with `_`, and the check of the designated requirement in `macos_verify`, not in `verify`. `scripts/release-smoke.mjs` needed no change. Owner step S5 passed on 31 December 2026 (section 2.6). **The certificate commit** (after S6, closes #513): `src-tauri/macos-release-cert.pem`, the `cert.pem` of the owner, byte for byte, with a static test in `scripts/release-workflow.test.mjs` (one certificate, no private key, the extensions that the key step checks, and the fingerprints of section 13). `release.yml` needed no change. The removal of `spikes/updater/` can now be done, in a separate small PR.
- **Wave 4, size M, high risk. Live: no.** It changes `release.yml` after U6, so it waits for U6.
