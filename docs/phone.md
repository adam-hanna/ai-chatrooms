# The phone app and remote access: the developer guide

This file is for developers and for the owner. The text for users is on the documentation site: `site/guide/phone.md` ("The phone app") and `site/guide/remote-access.md` ("Remote access"). The engineering design is `docs/design-phone.md` (epic #486), and its issues are in `docs/design-phone-issues.md`. Where this file and the design differ, the design is right: tell the owner and correct this file.

Nothing of the phone app ran on a real phone yet, and no run contacted a public relay or the lookup service. The section "Not verified" below lists what that means.

## State (1 January 2027)

- Merged: the issues 0.1 to 4.3 of `docs/design-phone-issues.md` and the spike S0: the shared crate, the desktop side (endpoint, key store, settings file, pairing, bridge, tray and the life of the app), the client of the phone, the phone app in Rust, the narrow layout, the screens that only the phone has, the builds, the signing and CI (#531, PR #612), and the scenario test (#532, PR #621). Also merged: #598, #599 and #604; "Start at login" from the OS (#624, PR #630); the tries of a paired phone on a direct path (#628, PR #621); each action off with no connection, a notice under a sheet and the Android system bars and keyboard (#632, #616, PR #635); the redial and the take-over at the key check (#638, #639, PR #642); the camera scan on the iPhone (#613, PR #643); the licence notices in the `.apk` and the `.ipa` (#611, PR #644); the Android scan with the open-source decoder ZXing (#647, PR #651); the security review (#533, PR #654) and its follow-ups (#655, PR #656); the scene manifest of iOS (#646, PR #653); this guide (5.2, #534, PR #634).
- Done: the owner step P0 (#535, 31 December 2026): the key with its two backups, the committed certificate SHA-256 and the four secrets. The release runs of the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2` (1 January 2027) signed the `.apk` with the release key: the last row of the P0 table ("P0" below). The release run of `v0.2.0` (53188468156, 1 January 2027) signed `AI-Chatrooms_0.2.0_android-arm64.apk` with the same key.
- Released: `v0.2.0`, the first release (not a pre-release) with the phone app, is published as the latest release (1 January 2027). It has the signed `.apk` and the `.ipa` with no signature.
- Open: the owner step P1 (#536). Owner decision of 1 January 2027: `v0.2.0` does not wait for it, and the session comes after the release ("P1" below). `v0.2.0` was published with P1 open, and #536 has no milestone now. By the agreement of the owner of 1 January 2027, the epic #486 stays open, with no milestone, until P1; the milestone `v0.2.0` is closed. Also open: #625 (the iPhone list of computers in the Keychain, and Hide or Minimize during a pairing), #631 ("Start at login" on macOS after a change in System Settings), #636 (remove one phone after a start with remote access off), #645 (a reload of the page on Android), #648 (a close code that reaches the phone as a lost connection) and #649 (the time away after a proof prompt).
- The iPhone app is experimental (owner decision of 29 December 2026): an `.ipa` with no signature. No store and no registration (owner decision 3), and no Apple Developer account.

## How it works

The phone app is a second screen of the human, not a member and not an external member (design 1.1). The state of the rooms stays in the desktop core. The phone stores only its key, its list of computers and its own settings (design R2).

### The parts

| Part | Where | What it does |
| --- | --- | --- |
| The shared crate `aichatrooms-remote` | `src-tauri/remote/` | The frames and their limits (`wire.rs`), the rule of each command and event for a phone (`surface.rs`), the pairing text, the six digits and the pairing key (`pairing.rs`), the rule of a key store (`identity.rs`), the list of computers of a phone (`paired.rs`), the client of the phone (`client.rs`) and the view types of the UI (`view.rs`). No Tauri, no type of `ai_chatrooms` and no provider name |
| Remote access in the desktop core | `src-tauri/src/remote/` | `RemoteService`: the `iroh` endpoint with its accept loop and its counts (`endpoint.rs`), the key store of the OS (`identity.rs`), `remote.json` and its check (`settings.rs`), the pairing and its panel of the OS (`pairing.rs`, `notices.rs`), the calls and the ledger (`bridge.rs`), the event lanes of each phone (`phones.rs`) |
| The life of the desktop app | `src-tauri/src/background/`, `src-tauri/src/remote/login.rs` | The tray, the close of the window, "Keep the computer awake", and the login item of "Start at login": `background/autostart.rs` calls the OS, and `remote/login.rs` decides when to read and write it (design 13, #624) |
| The settings group of the desktop | `src/features/remote/` | The group "Remote access": the switch, the texts of design 19.3, "Pair a phone" with the QR code, the list of phones, start at login, stay awake, the own relay and "Reset remote access" |
| The phone UI | `src/phone/` | The four modules that the phone build exchanges (`src/phone/modules.ts`, design 4.3), the back stack, and the screens that only the phone has: the list of computers, pairing, "Connecting", the lock and the group "This phone" (`src/phone/shell/`) |
| The phone app in Rust | `mobile/src-tauri/` | A Tauri mobile app with its own `Cargo.lock`, not in the workspace. The app lock (`lock.rs`, with the two clocks of `clock.rs`), the return events of each system (`returns.rs`), the proof of the user (`device.rs`, `proof.rs`), the notifications (`notices.rs`), the key and the list of computers (`keys.rs`), the cover of the screen and `FLAG_SECURE` (`screen.rs`), the camera scan (`camera.rs`, `scan.rs`), the licence notices in the program (`licences.rs`, `build.rs`), and the mock computer of a debug build (`mock.rs`, `standin.rs`) |
| The local plugins of the phone | `mobile/plugins/` | `insets`: the system bars and the keyboard of Android (design 14.1). `scan`: the camera scan of Android with CameraX and ZXing core 3.5.3, QR codes only (design 19.5, #647). Neither gives the webview a command or a permission |

The phone runs the same React UI as the desktop, in the form `phone` (`<html data-form="phone">`). Each rule of the narrow layout is in a `*.phone.css` file and starts with `[data-form="phone"]` (design 14.1). A button of a command that a phone cannot call does not show: `src/core/platform.ts` reads the surface from `src/bindings/RemoteSurface.json` (design 4.3).

### The connection

- The transport is `iroh` 1.7: a QUIC connection to a public key, encrypted from end to end. When the two devices cannot reach each other directly, the packets go through a relay (design 10).
- The computer publishes its relay URL, not its IP addresses, in the lookup service of `iroh`, under its public key. The phone looks up that record when its stored relay does not work. The phone publishes nothing (design 10).
- With no own relay, the computer uses the public relays of the `iroh` preset. With an own relay, only the relay map changes: the computer still publishes its record (the relay URL only) to the lookup service of the company behind `iroh` (design 19.3, `remote/endpoint.rs`, `NetConfig::public`).
- Off means off: no endpoint, no socket, no lookup and no relay (`tests/remote_off.rs`).
- The accept loop ignores each connection through a relay from a key that is not in the list, with no answer. Only the key that the TLS handshake proved allows a connection (design 8.5). The loop also limits the tries of devices that it does not know yet. A connection gives back its tries of a stranger at the key check, so a paired phone on a direct path does not use them up (#628, PR #621).
- One key holds at most two slots. When a paired key has no free slot, the new connection takes over each slot of that key at the key check, and each older connection of the key closes with `Replaced` (#638, PR #642; design 8.5, "The take-over at the key check"). The phone shows "A newer connection of this phone to the computer is open." and stops trying until the user selects "Try again now" (`wire::CloseCode::tries_again`). A removed phone takes over no slot.
- When a connect is refused because the `Retry` token came back by another route, the phone dials again at once, then once more with a new endpoint with the same key (#638, `client.rs`, `dial_with_redials`).
- With no connection, each control of a change is off with "Off while the phone has no connection to the computer." (`src/features/actionsOff/actionsOff.tsx`; design 12). A message that was open when the link broke is sent again after the reconnect with the same request ID, for up to 5 minutes, and the computer posts it at most once (#632, `OPEN_CHANGE_LIFE`).
- Known limit #648: in a rare order of packets, a close code of the computer reaches the phone as a lost connection, and the phone connects again.

### Pairing

1. At the computer, Settings, "Remote access": the user turns on the switch and answers the question of the OS "Turn on remote access?" (`remote/notices.rs`, `turn_on_question`).
2. "Pair a phone" makes a code: a QR code and, with "Show as text", the same text. It is good for 5 minutes and for one try. The app has no Copy button (design 8.1).
3. The phone scans the code (`phone::CAN_SCAN` is true on Android and iOS), or the user types or pastes the text. The typed code always works. On Android the scan uses the local plugin `mobile/plugins/scan` (CameraX and ZXing core; no Google Play services and no data to Google; design 19.5, #647). On iOS it uses `tauri-plugin-barcode-scanner` (AVFoundation) through the one binding file `mobile/src-tauri/src/ios_binding.rs` (#613). A scan ends after 2 minutes (`scan::LIMITS`) and when the app goes to the background, on both systems. A QR code that is not a pairing code gives "This is not a pairing code of AI Chatrooms." The phone derives the pairing key from the secret, connects with it, sends its name and its device key, and shows six digits.
4. The computer shows a panel of the OS with the name of the phone and the same six digits. The buttons are "Allow" and "Do not allow". A close of the panel and Escape answer "Do not allow" (design 8.2).
5. The entry stays "Not confirmed" until the first connection of the phone proves its device key, and ends after 10 minutes with no connection (design 8.3). The computer holds at most 8 phones.

### What a phone can do

A paired phone can do almost all that the desktop UI does. Only at the computer: pairing, turning remote access on, its settings, updates, the export, the choice of a CLI file and the data folder (design 5, R7). A phone can take rights away: remove itself ("Remove this computer"), remove another phone by its short key, and turn remote access off (design 8.4).

The short key of a phone is the first 8 hex characters of its public key (`pairing::short_key`). The computer shows it for each phone in the list ("Key <short key>."), and "This phone" on the phone shows the short key of the phone itself. The phone app cannot read the list of the computer, so "Remove another phone" takes the short key that the user types (design 24, issue 4.1).

### The proof of the user and the app lock

- The phone Rust, not the webview, asks for the screen lock of the phone (face, fingerprint or the code) before each risky action. The core computes the same rule from the arguments and refuses a risky call with no confirmation for exactly that call (design 16.1). The risky commands are the entries with `Confirm::Always` or `Confirm::When` in `src-tauri/remote/src/surface.rs`; "Remove another phone" and "Turn off remote access" are control frames that the phone Rust proves itself.
- A phone with no screen lock cannot do a risky action. The prompt asks the OS fresh each time, and its answer "no screen lock" refuses the action with "This phone has no screen lock, so the app cannot ask for your confirmation. Set a PIN or a screen lock on the phone first." (`mobile/src-tauri/src/device.rs`, `NO_DEVICE_LOCK`; `phone.rs`, `prove`). The same answer refuses "lock off".
- The app lock is on by default: a new process starts locked when the phone has or may have a screen lock, and after 5 minutes away the app locks (`lock.rs`, `LOCK_AFTER`). The time away counts on two clocks (#533, `lock.rs`, `away_long`; `clock.rs`): the boot clock of the OS (`CLOCK_BOOTTIME` on Android, `CLOCK_MONOTONIC` on iOS), which counts while the phone sleeps and which nobody can set, and the wall clock. The app locks when either clock says 5 minutes or more, when the boot clock goes back, or when the wall clock went back by more than 30 s against the boot clock. So a large step of the network time can give an extra lock. No reading goes to a file.
- On iOS the app has a scene manifest (#646, `Info.ios.plist`; design 24). Only "did become active" (`Focused(true)`) ends a time away on iOS, so the cover goes after Control Center, the notification centre or another system sheet with no trip to the background (`returns.rs`). When iOS ends the scene in the background, the app stops (`Destroyed`), and the next open is a new start behind the lock. After the camera question, the iOS scan waits up to 3 s (`scan::Limits::back`) for "did become active", else it ends with "No code was read. Type the code that the computer shows."
- "Remove another phone": the phone Rust checks the typed short key (else "The short key of a phone has 8 characters: 0 to 9 and a to f.") and names the phone by it in the prompt: `Remove the phone with the short key "<short key>" from "<computer>"` (`proof::remove_phone_text`). The webview gives no text of the prompt (#533).
- Each phone key has its own share of the confirmed request IDs of one boot of the desktop app: 512 (`REQUEST_IDS_EACH`, `remote/mod.rs`). A phone that used its share gets "This request ID was used before." for each confirmed call until the desktop app starts again. Its confirmed control frames ("Remove another phone", "Turn off remote access") change nothing, and the phone shows only its "request went to the computer" text, with no notice after it. The share of one phone does not stop the other phones; the limit of all phones together is 4096 (`REQUEST_IDS_MAX`) (#533, #655).
- The switch "Show room and agent names" needs no proof (`Phone::apply_settings`): a design choice. On a phone with no screen lock, the answer "no screen lock" opens the app lock, so such a phone unlocks with one tap (design 16.1).
- In the log of the phone, `device_lock=None` is the status `DeviceLock::None` of `device.rs`: no screen lock is set. `device_lock=Unknown` means that the status did not say.
- While the app is locked, the phone Rust refuses each command and sends no content to the webview. On Android the window has `FLAG_SECURE` while the lock is on. iOS has no such flag: only the cover of the UI hides the screen in the app switcher, and nobody checked it on an iPhone (design 12 and 24).

### Notifications

The computer decides each notice with the rules of `notify/` and sends the frame `Notice` to each connected phone. The phone Rust shows it as a local notification. By default a notification has no room and no agent name ("An approval waits"); the switch "Show room and agent names" in "This phone" is off by default. The phone can only turn off a kind that the computer sends. There is no push server: the phone gets notifications only while the app runs (design 17, `mobile/src-tauri/src/notices.rs`).

### Versions

A phone and a computer connect only with the same major and minor version of the app (design 7.5). The phone shows "Update the phone app." or "Update the app on the computer." A patch release keeps the protocol snapshot of its minor version (the release check of PR #612, `scripts/release-version.mjs`).

## Commands and scripts

Run each one from any folder with `pnpm --dir <worktree> <script>`.

| Task | Command |
| --- | --- |
| The phone UI in a browser, with the fake core of `src/phone/dev/` | `dev:phone` (port 1520 or the next free one) |
| The phone UI for the Tauri dev server of the phone app | `phone:ui` (the `beforeDevCommand` of `mobile/src-tauri/tauri.conf.json`) |
| Build the phone UI | `build:phone` (output in `mobile/dist/`, which git ignores; the `beforeBuildCommand` of the phone app) |
| The tests of the phone crate on the host, with and without the mock computer | `phone:test` |
| Clippy of the phone crate | `phone:lint` |
| Format the phone crate, or check the format | `phone:fmt`, `phone:fmt:check` |
| Write the snapshot of the phone protocol | `remote:snapshot` (`-- --compatible` for a change that only adds; design 7.5, `AGENTS.md`, "The phone snapshot") |

The shared crate and the remote tests of the desktop (`src-tauri/tests/remote_*.rs`) run in `test:rust`, `lint:rust` and `fmt:rust`.

The scripts in `mobile/scripts/` (PR #612 and later). Each one has its usage in its header:

| Script | What it does |
| --- | --- |
| `ios-init.sh <Tauri CLI>` | Makes the Xcode project (`tauri ios init --ci`) and links `libresolv` into the app. Without it, each iOS link fails. Run it again after each `tauri ios init` |
| `check-apk.sh <app.apk> <version>` | Checks the package name, the version name, no `debuggable` flag, the arm64 library, and one notices file of the target whose whole text is in the library, of the unsigned release `.apk` |
| `check-ipa.sh <build folder> [<copy to>] [<version>]` | Checks the `.ipa`: one app, the identifier, the iPhone platform, no provisioning profile, the camera text of `Info.ios.plist`, and the notices file; then copies it to its release name |
| `sign-apk.sh <unsigned.apk> <signed.apk> <certificate SHA-256>` | Aligns and signs the `.apk` with the release key from the environment, and fails (with no output file) when the signer certificate is not the expected one. Its header has the commands of owner step P0 |
| `sign-apk-test.sh <unsigned.apk>` | Tests `sign-apk.sh` with two throwaway keys |
| `launch-android.sh`, `launch-ios.sh` | Start a debug build with the mock computer on an emulator or a simulator, and fail unless the app connects and a room draws (`mobile.yml`) |
| `ocr.swift <image.png>` | Prints the text of a screenshot with the Vision framework of macOS; `launch-ios.sh` runs it on the screenshot of the simulator |
| `android-screen-checks.sh`, `page-eval.mjs`, `screen-values.js`, `screen-verdict.mjs` | The screen checks of the Android emulator after `launch-android.sh`: the system bars, the keyboard, the turns, the dark mode and the cutout (#635; `scripts/screen-verdict.test.mjs` tests the verdicts) |
| `scan-checks.mjs libraries\|decoder-test <gen/android folder>` | After an Android release build: fails when the app holds a library of Google Play services, ML Kit, Firebase or the data transport of Google, or no ZXing core; runs the decode test of the scan plugin (#647) |
| `android-libraries.init.gradle` | A Gradle init script of the Android release builds: it writes the resolved Maven libraries and fails the build on each difference with `scripts/notices/android-libraries.json` (#611) |

## Build and install from source

The app is for developers: no store and no registration (owner decision 3). Each release has an `.apk` for Android and an `.ipa` with no signature for the iPhone. You can also build them yourself. You need the root install (`pnpm install`), the Tauri prerequisites for Android or iOS, and the target of the phone in the toolchain of `rust-toolchain.toml` (`rustup target add aarch64-linux-android` or `aarch64-apple-ios`). The commands below are those of `mobile.yml` and `release.yml`. Run them in the folder `mobile/`, with the Tauri CLI of the root install (`../node_modules/.bin/tauri`):

- **The notices (optional).** To get the licence notices in the app, write the file of the target first with `pnpm notices -- --target aarch64-linux-android` (or `aarch64-apple-ios`) in the root of the tree, and add `--config src-tauri/tauri.notices.conf.json` to the build command. With no notices file, the build works, and "Third-party notices" in "This phone" shows an error.
- **Android** (JDK 21, the Android SDK and NDK, `NDK_HOME` set): `tauri android init --ci`, then `tauri android build --apk --target aarch64 --ci`. The unsigned file is `src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk`. Sign it with your own key (Android installs no unsigned `.apk`), then install it with `adb install <file>`. An `.apk` with another signature than the one on the phone does not install over it: remove the app first, and pair again.
- **iPhone** (a Mac with Xcode): `scripts/ios-init.sh ../node_modules/.bin/tauri`, then `tauri ios build --target aarch64 --no-sign --ci`. Sign the `.ipa` with your Apple ID (the site page "The phone app" gives the steps), or open the Xcode project in `src-tauri/gen/apple/` and run the app on your phone with your own team. A run from Xcode is not verified.
- **A debug build with the mock computer** (`--debug --features mock-computer`): the app starts with one computer in memory that answers from `mobile/src-tauri/fixtures/computer.json`. It contacts no relay and no computer. A release build with this feature does not compile (`mobile/src-tauri/src/lib.rs`).

The phone app needs Android 7.0 (API 24) or iOS 15.0 (`mobile/src-tauri/tauri.conf.json`). No version was tried on a real phone.

## Release

The release steps are in `AGENTS.md`, "Current state", and in `docs/design-updater.md`, sections 10.1 and 10.2. What the phone adds:

- **The version.** Raise the version in `src-tauri/Cargo.toml` and also in `mobile/src-tauri/Cargo.toml` and `mobile/src-tauri/tauri.conf.json`. On a phone, the Tauri CLI takes the version of the app only from `tauri.conf.json`. The job `version` runs `scripts/release-version.mjs --fetch`, which fails when the three versions differ, and when a patch release changes the protocol snapshot of its minor version.
- **The jobs.** `android` builds the unsigned arm64 `.apk` (with the notices, the library check of `android-libraries.init.gradle` and `scan-checks.mjs`), `ios` runs `phone:test` on the macOS host and builds the `.ipa` with no signature (with the notices), and `sign_apk` (environment `release-signing`, only for a draft from a tag `v*`) signs the `.apk` with `mobile/scripts/sign-apk.sh` and the expected certificate SHA-256 of `mobile/scripts/android-cert.sha256`. With no key and no `android-cert.sha256`, the release has no `.apk`, and its notes say so. With only one of the two, `sign_apk` fails. The file is in the commit from 31 December 2026 (owner step P0), so a run from a tag signs the `.apk`, and fails when the environment has no Android key. The release files are `AI-Chatrooms_<version>_android-arm64.apk` and `AI-Chatrooms_<version>_ios-unsigned.ipa`. The jobs `attest` and `release` put both into `SHA256SUMS` and the attestation, and take only a signed `.apk`.
- **The proof run** (`signing_proof`, not from a tag): the job `sign_apk_proof` runs the steps of `sign_apk` with a throwaway key that it makes, as `sign_proof` does for the update files. No release takes its `.apk`.
- **The notices.** The `.apk` has `assets/THIRD-PARTY-NOTICES.txt`, and the `.ipa` has `Payload/AI Chatrooms.app/assets/THIRD-PARTY-NOTICES.txt`; `mobile/src-tauri/build.rs` puts the same text in the program, for "Third-party notices" in "This phone" (design 20.1, #611). The Android app holds 92 Maven libraries, each under an open-source licence, and three MPL-2.0 crates that only the Android program has (`selectors`, `cssparser` and `dtoa-short`, through `wry`), with no change of their code. `scripts/notices/allow.json` allows them by name, only for `aarch64-linux-android`, by the owner decision of 31 December 2026 (`option-ext`, MPL-2.0 too, has its own entry for each target).
- **The approval.** The job `sign_apk` waits for the same approval as the job `sign`. Before the approval, also compare `mobile/scripts/sign-apk.sh` and `mobile/scripts/android-cert.sha256` with the last signed release (`docs/design-updater.md`, section 10.2). The first release with a signed `.apk` has no earlier tag with `android-cert.sha256`, so the diff shows the file as new: compare its value with the line "SHA256: ..." of `keytool -list` for your key.
- **`mobile.yml`** builds both apps and starts each one on an emulator (API 34 and 35, with the screen checks) or a simulator with the mock computer, and makes the release builds with their checks: on PRs into `main` that change a phone file, on tags `v*`, by hand, and each week on `develop`. Run it by hand on `develop` after a change of the phone app: `gh workflow run mobile.yml --ref develop`.

## Owner steps

The owner step that is still open for the phone: P1 (#536, the session with real phones) below. The owner decided on 1 January 2027 that `v0.2.0` does not wait for it, and `v0.2.0` was published on the same day with P1 open. From the updater, S5 and S6 (the fixed macOS certificate of U10, #513) are done since 31 December 2026, and S4 (the proof with two pre-releases) passed on macOS on 1 January 2027: `AGENTS.md`, "Current state", and `docs/design-updater.md`, sections 12.4 and 13. P0 (#535, the Android signing key) is done, with the last row of its table. S3 (the update signing key and the commit of its public key) is done since 31 December 2026. The app needs no store, no registration and no Apple Developer account.

### P0: the Android signing key (#535)

About 15 minutes. Make a new key on your own machine. Do not use the key of `vibe-code`. The commands are in the header of `mobile/scripts/sign-apk.sh`:

```sh
keytool -genkeypair -v -keystore aichatrooms-release.jks -storetype PKCS12 \
  -alias aichatrooms -keyalg RSA -keysize 4096 -validity 10000 \
  -dname "CN=AI Chatrooms"
keytool -list -v -keystore aichatrooms-release.jks -alias aichatrooms
```

1. Keep two backups of the key store and its passwords, in two different places. A lost key means that each user must remove the app and pair again (design 20.2).
2. Commit only the value of the line "SHA256: ..." of the second command, as `mobile/scripts/android-cert.sha256`, with a PR.
3. Put these secrets into the environment `release-signing`: `ANDROID_KEYSTORE` (the key store file in base64, `base64 -i <file>`), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`.
4. Give the agents only the fingerprint of the certificate, never the file or a password.

| Step | Result | Date |
| --- | --- | --- |
| The key made, with two backups | The key is made. The owner confirmed the two backups on the same day. | 31 December 2026 |
| `android-cert.sha256` committed | Committed with PR #659: `5C:87:53:CA:73:C2:DE:B6:59:B3:9D:DA:CE:C9:4C:E2:86:D1:D5:C2:61:3E:91:D4:BD:43:F5:20:D4:41:94:1F` | 31 December 2026 |
| The four secrets in `release-signing` | Set. The orchestrator read the four secret names in the environment through the GitHub API. The environment has the owner as required reviewer and permits only tags `v*`. A tag ruleset restricts the creation, the update and the deletion of tags `v*`. | 31 December 2026 |
| A draft from a tag has a signed `.apk` | Yes. The draft of `v0.2.0-rc.1` (run 53086181571) had `AI-Chatrooms_0.2.0-rc.1_android-arm64.apk`, and the draft of `v0.2.0-rc.2` (run 53097092922) had `AI-Chatrooms_0.2.0-rc.2_android-arm64.apk`. In both runs the job `sign_apk` printed "V3.0 Signer: certificate DN: CN=AI Chatrooms" and "sign-apk: signed/AI-Chatrooms_<version>_android-arm64.apk is signed with the certificate 5c8753ca73c2deb659b39ddacec94ce286d1d5c2613e91d4bd43f520d441941f": the value of `android-cert.sha256` above. Both pre-releases were published. After the publish of `v0.2.0` (1 January 2027), both pre-releases were deleted; their tags stay. The release `v0.2.0` (run 53188468156) has `AI-Chatrooms_0.2.0_android-arm64.apk`, signed with the same certificate. | 1 January 2027 |

P0 is done with PR #659, which closes #535. The first release runs from a tag, the two pre-releases of the update proof (owner step S4, `docs/design-updater.md`, section 12.4; `docs/drivers.md`, "The update proof before `v0.2.0` (#485)"), filled the last row.

### P1: the session with real phones (#536)

Owner decision of 1 January 2027, in the words of the owner: "We can push this without testing phones". So `v0.2.0` does not wait for this session (`docs/design-phone.md`, section 21.4). The session comes after the release. Until it runs, the result of each step in the table below is "not done".

Design 21.4: about two hours, with an Android phone, an iPhone and the release build. Steps 1 and 13 need a Mac or a Windows computer with a signing tool. Step 13 needs a week, so start with the iPhone. Step 14 needs a Mac and records a known limit (#631). Before you write a result here, remove each name, address, code and ID from the text and the screenshots.

| # | Step (design 21.4) | Android | iPhone | Notes |
| --- | --- | --- | --- | --- |
| 1 | Install the `.apk`. Sign and install the `.ipa` with a free Apple ID | | | |
| 2 | Pair on Wi-Fi. Pair on mobile data. Refuse one pairing | | | |
| 3 | Read a room, send a message, answer an approval, create a room with the wizard, change a setting | | | |
| 4 | Go from Wi-Fi to mobile data during a turn. Put the phone away for 10 minutes and come back | | | |
| 5 | Restart the computer with start at login. Give it a new IP address | | | |
| 6 | Close the window at the computer: the phone goes on. Let the computer sleep: the phone says so | | | |
| 7 | The face, the fingerprint and the code for a risky action: "Always allow" for each `git commit`, and the switch "Full auto for every agent" on and off. Compare the words with those on the computer. The app lock | | | |
| 8 | The camera: the scan of a real code on a laptop screen, also with a colour inversion of the screen; the camera question and a refusal (on Android too); the end at 2 minutes and in the background; on iOS, that "did become active" comes within 3 s of the answer to the camera question. The keyboard, the back gesture, the safe areas, the phone on its side | | | |
| 9 | A notification with the app behind another app. See when it stops | | | |
| 10 | Remove the phone at the computer while it is connected | | | |
| 11 | Update the desktop app on macOS: see which questions macOS asks. Also with the phone connected (with remote access on, the update dialog has no "Restart when they finish": `docs/design-updater.md`, section 7.6) | | | |
| 12 | The question of the Windows firewall, the question of macOS for the local network, and the question "Local Network" of the iPhone. Developer Mode on the iPhone | | | |
| 13 | After 7 days: sign the `.ipa` again. The pairing must stay | | | |
| 14 | Start at login on macOS (issue #624, limit #631): turn the switch on, then turn "Allow in the Background" off for the app in System Settings, then look at the page. Record what the switch shows (today: on), and whether macOS shows a "background item added" notice at the turn on | macOS only | macOS only | |

Each result is "passed", "failed" or "not done".

### Hand checks that the designs list

| Check | Source | Result |
| --- | --- | --- |
| A "Deny" in the macOS keychain panel gives one panel and the state "refused" | `docs/design-phone.md`, section 24 (the store of the OS) | |
| The cover hides the content in the app switcher of an iPhone | `docs/design-phone.md`, sections 12 and 24 | |
| `FLAG_SECURE` on Android, also after the developer option "Don't keep activities" | `docs/design-phone.md`, section 24 (issue 3.1) | |
| The answer "no screen lock" on each system: the app lock opens, a risky action is refused | `docs/design-phone.md`, sections 16.1 and 24 | |
| "Start again on this phone" removes the notifications of the system | `docs/design-phone.md`, section 24 (issue 3.1) | |
| "Start again on this phone" while a pairing waits for the computer: the pairing stops, and its computer does not go into the list | `docs/design-phone.md`, sections 16.1 and 24 (issue 3.1) | |
| iOS: after a system sheet (the prompt of the screen lock), the app counts as back in front (the event `Focused`, since iOS sends no `Resumed` after a system sheet), and after a proof in the prompt of the app itself, the time of the prompt does not count as time away | `docs/design-phone.md`, sections 16.1 and 24 (issue 3.1) | |
| Android: after a lost Keystore key, the phone makes a new key store and "Start again on this phone" works | `docs/design-phone.md`, section 24 (issue 3.1) | |
| The app lock and the clock: lock the phone for more than 5 minutes with the app in the background, then open it (the app must be locked); set the clock of the phone back during a time away (the app must be locked). On iOS and on Android | `docs/design-phone.md`, sections 16.1 and 24 (#533) | |
| The window events around the Face ID or fingerprint prompt of the app (the log of the phone has them) | issue #649 | |
| iOS and the scene: Control Center and the notification centre over the app (the cover goes at their end); the events of the camera question, the notification question and the Face ID prompt; the lock button on iOS 26 and 27; a new start behind the lock after iOS ends the scene in the background; the camera, Face ID, the notifications and the cover over the app switcher with the scene life cycle | `docs/design-phone.md`, section 24 (#646) | |
| Android: the camera question and a refusal, and a second refusal | `docs/design-phone.md`, section 24 (#613, #647) | |
| The tray on macOS, Windows and a Linux desktop, also in the AppImage | `docs/design-phone.md`, section 24 | |
| The macOS questions after an update with the ad-hoc signature, and with the fixed certificate (U10, S5) | `docs/design-phone.md`, section 9.5; `docs/design-updater.md`, sections 2.6 and 7.6 | |

## Not verified

The full list is in `docs/design-phone.md`, section 24. The points that matter most for a user:

- Each behaviour on a real phone, on mobile data and through a relay. No test contacted a public relay or the lookup service. The phone UI ran in Vitest and in headless Chrome with the fake core, the phone crate on the host with the mock computer, and the debug builds with the mock computer in `mobile.yml` on an Android emulator (API 34 and 35) and an iPhone simulator (design 24). No run showed a code to the camera of the emulator, and the simulator has no camera.
- The build of `iroh` 1.7 for Android and iOS on a real phone, and the web worker of the Markdown renderer in the Android webview.
- The early filter of section 8.5 on a real network, on Windows and on Linux. A relay that does not follow its protocol can let a device learn the IP addresses of the computer (design 8.5, point 6).
- The key store of the OS: no test and no dev run touched it. The map of its faults was read in the source.
- Whether a command in the sandbox of Ask or Edit in worktree can reach the key store on Linux or Windows (design 9.6; issue 5.1 checks it).
- The macOS questions after an update, and whether a fixed certificate removes them.
- That iOS keeps the key when the same free Apple ID signs the app again (P1, step 13).
- The Apple text on Developer Mode for such an app (design 20.2 has it from general knowledge).
- The speed limit of the public relays: the vendor gives no number.
- Whether a direct install of the `.apk` works in the countries where Google already asks for a registered developer (design 20.2).
- The login item, the tray, the panels and the sleep lock on each system: the tests use a fake of each call of the OS.
- iOS: the files of the phone are not excluded from the iCloud backup (design 24).
- iOS and the scene manifest (#646; design 24): the events after Control Center, the notification centre, the camera question, the notification question and the Face ID prompt; that "did become active" comes within 3 s of the answer to the camera question; the lock button on iOS 26 and 27; that the app stops when iOS ends the scene and that the next open is a new start behind the lock; and that the start, the plugins (camera, Face ID, notifications) and the cover over the app switcher work with the scene life cycle. The simulator cannot open Control Center or end a scene.
- The clock of the app lock on a phone (#533; design 24): that the iOS `CLOCK_MONOTONIC` does not move when the user sets the clock and goes on while an iPhone sleeps, and that the Android `CLOCK_BOOTTIME` counts the deep sleep. The host tests use a clock of the tests.
- The time away after a proof prompt (#649).
- The camera scan on a real phone: a code on a laptop screen with ZXing core, the camera question and a refusal, and the end of a scan at 2 minutes and in the background (design 24; P1, step 8).
- Android: Android 7 to 10 and Android 16, the keyboard with the phone on its side (the text field can be partly under the keyboard), and the reload of the page after a system change or a stop in the background (#645).
