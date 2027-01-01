# AI Chatrooms

Instructions for coding agents (Claude Code, Codex, and others) working in this repo.
`CLAUDE.md` is a symlink to this file. Edit `AGENTS.md` only.

## What this is

A desktop app where one person creates chat rooms, puts several AI coding agents in each, and lets them hand work to one another. The app starts and drives every agent itself through the vendor CLIs' headless protocols. The product name is AI Chatrooms. New code and configuration use the identifier `aichatrooms`, for example `AICHATROOMS_LIVE_TESTS`, `.aichatrooms/` and `aichatrooms bus-proxy`. The file name of the PRD and the code in `spikes/` keep the old name.

The spec is `docs/PRD Agent Rooms — a desktop app for multi-agent chat rooms.md`. It is the source of truth. Read the relevant section before designing or building anything, and cite section numbers (for example "PRD 7.2") in commits and PR descriptions when a change implements one.

## Current state

Milestones M0 to M5 (PRD 13) are complete. The M3 "done when" passed with the live test `live_m3` on 12 December 2026 (`docs/drivers.md`, "The M3 live test (#285)", "The runs of 12 December 2026"). The live test `live_m5` gave the proof of M5 in three runs on 22 December 2026 (`docs/drivers.md`, "The M5 live test (#397)", "The three runs: summary"). The owner session before the first release ran on 22 and 23 December 2026 on the draft release 0.1.0 (`docs/drivers.md`, "The owner session before the first release", "The session of 22 and 23 December 2026: results"). With C1 of `live_m5`, its step 13 gave the live proof of sentence 3 of the M5 "done when" as the PRD words it (the user tells the moderator during the run). The session gave no live proof of the hold and the manual delivery in a room of an earlier version (the owner accepted `tests/m5_scenario.rs` alone for them on 23 December 2026), of the Replace from Codex to Claude Code, or of the timeline rows of an allowed message in the UI. On 24 December 2026 the owner closed #397 and the epic #378 (M5), and #33, #317 and the epic #30 (M4).

The session found #439, #440 and #441. PR #443 fixed #439, and PR #445 fixed #440 and #441 (both merged on 23 December 2026). Issue #444 (the trust indicator was not shown in the screenshots of the session) is closed: PR #453 removed the two silent paths of the indicator. A folder that the app cannot read is now an error and not a missing folder, and a failed read shows "Repository trust unknown" in the room header. The cause in the owner session is not proven. PR #448 (#447) lets the user set each count guardrail to "No limit". Issue #454 (the limit of `docs/design.md`, section 4.5: a tool command in a new session can outlive its agent in the first 2 s) waits for a decision of the owner.

Version 0.1.0 is published (29 December 2026). It has no updater: each user replaces it by hand one time with `v0.2.0` (`site/install.md`, "Updates"). Version 0.2.0 is published as the latest release (1 January 2027, 21:05 UTC): the tag `v0.2.0` on commit `e209d98f`, the release run 53188468156 of `release.yml` (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)", "The release `v0.2.0` (1 January 2027)"). It is the first release (not a pre-release) with the updater. After the publish, with the agreement of the owner, the epic #485 was closed on 1 January 2027, and the milestone `v0.2.0` is closed (83 closed items, none open). The epic #486 (the phone app) stays open, with no milestone, until the session with real phones (#536).

The in-app updater (#485, `docs/design-updater.md`) is in `v0.2.0` (published on 1 January 2027). Merged: U1 (#504), U2 (#505), U3 (#506), U4 (#507), U5 (#508), U6 (PR #575), U7 (#510), U8 (#511, PR #603) and U9 (#512): the check, the offer, the download, the question about the agents that work, the hold on new work, the install, the restart, the database copy, the release workflow and its scripts, the update smoke test, the UI and the documents. The owner did owner step S3 (the update signing key) on 31 December 2026, and the key commit of U6 (PR #661) put `plugins.updater` with the public key of the owner in `tauri.conf.json`. U10 (#513) built the jobs of the fixed macOS certificate (decision D10; `docs/design-updater.md`, section 10.2, "As built (U10)"). The owner did owner step S6 (the certificate, section 13) on 31 December 2026: the environment `release-signing` has the two certificate secrets, and the commit has the public certificate `src-tauri/macos-release-cert.pem` (the certificate commit of #513). So a release from a tag signs the macOS app with the certificate; with only one of the two, it fails at the job `macos_sign`. The first runs from a tag, the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2` of owner step S4 (1 January 2027), signed the macOS app with the certificate. The owner did owner step S5 on 31 December 2026, and it passed: the certificate keeps the folder permissions, and the self-update in `/Applications` works with a certificate signature (`docs/design-updater.md`, section 2.6). The owner step S4 (the proof of section 12.4 with two pre-releases) passed on macOS on 1 January 2027 (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)"). The owner decided on the same day that macOS alone is sufficient for `v0.2.0`: no person ran the update on Windows or with the AppImage (`docs/design-updater.md`, section 15). The proof did not show that "Restart when they finish" waits for a running turn. Owner decision of 1 January 2027, before the publish ("accept"): for `v0.2.0` the automated tests alone cover that wait, and it stays not shown by a person. A release build checks the endpoint of `docs/design-updater.md`, section 3. A debug build with no `AICHATROOMS_UPDATE_ENDPOINT` shows "Updates are not set up in this build." and sends no request. The removal of `spikes/updater/` can now be done, in a separate PR (#671). The update smoke test of U8 (`docs/design-updater.md`, section 12.3, "As built by U8") installs and updates debug builds 0.0.1 and 0.0.2 with a throwaway key on the CI runners of macOS, Windows and Linux. It does not prove a release build with the real key, a release from GitHub, a Windows user with UAC on, or a quit through the menu or the window. The proof of section 12.4 gave the first two, on macOS only. The others stay not verified: `docs/design-updater.md`, sections 2.3, 12.3 and 12.4, `docs/windows.md`, "Not verified on Windows", and `docs/design-m4.md`, section 11.5, "Not verified on Linux".

The steps of a release (`docs/design-updater.md`, sections 10.1, 10.2, 10.6 and 13). An installed app updates only to a release from a tag `v*`: only a run from such a tag, with `draft_release` on and `plugins.updater` in `tauri.conf.json`, signs the update files with the update key and puts `latest.json` in a draft (the output `sign` of the job `version`). A run from `develop` makes a draft with no update signature: use it only for a look. Never publish such a draft: it would be the latest release with no `latest.json`, so each check of each installed app fails until the next release from a tag. The steps need owner step S3 (the environment `release-signing` with the owner as reviewer, the tag ruleset `v*`, the variable `UPDATER_PUBKEY` and the commit with the public key). The owner did S3 on 31 December 2026: `docs/design-updater.md`, section 13, lists what its record covers. Without `plugins.updater`, or with a public key that differs from `UPDATER_PUBKEY`, a run from a tag of 0.2.0 or later stops at the job `version`.

1. Raise `version` in `src-tauri/Cargo.toml` (and `Cargo.lock`), in `mobile/src-tauri/Cargo.toml` (and `mobile/src-tauri/Cargo.lock`) and in `mobile/src-tauri/tauri.conf.json` (the job `version` stops a run when the phone app has another version), and add the notes `docs/releases/<version>.md` (plain text, at most 600 characters, no link), with a PR. A pre-release has a version of the form `0.2.0-rc.1`. The first job of the release workflow (`version`) stops a run that would make a draft for a version that has a published release, or that has a tag when the run is not from that tag. In a run from a tag it also checks the form of the version, the notes file, and that `plugins.updater.pubkey` in `tauri.conf.json` equals the repository variable `UPDATER_PUBKEY`. From version 0.2.0 on (also `0.2.0-rc.N`), a run from a tag needs `plugins.updater`.
2. Delete an old draft release of the same version. `gh release create` does not replace a draft, so a run makes a second one with the same name and tag. The workflow does not find an old draft.
3. Push the tag `v<version>` on the merged commit. The tag ruleset lets only the owner do this. No tag starts the workflow (issue #497).
4. Start the run from the tag: `gh workflow run release.yml --ref v<version> -f draft_release=true`.
5. The run waits at the job `sign` for the approval in the environment `release-signing` (and before it at `macos_sign`, after the macOS build, and at `sign_apk`: approve each of them the same way). Before the approval, compare the workflow files with the last signed release: `git fetch origin --tags && git diff <last tag> <new tag> -- .github/workflows/ scripts/write-latest-json.mjs scripts/verify-update-files.mjs mobile/scripts/sign-apk.sh mobile/scripts/android-cert.sha256`. Each change must be one that the owner knows. Then open the run, click **Review deployments**, select `release-signing` and click **Approve and deploy**. Only the owner approves.
6. Look by eye at the draft build, and install the Windows preview by hand on a Windows 11 machine (`docs/windows.md`, "Not verified on Windows"). Before a release that changes the updater, Tauri or the plugin, run the update smoke test (`docs/design-updater.md`, section 12.3): `gh workflow run update-smoke.yml --ref <branch>`. GitHub offers the start by hand only for a workflow file on the default branch (`develop`); a pull request that changes `.github/workflows/update-smoke.yml` or `scripts/update-smoke.mjs` also runs it.
7. Merge `develop` into `main`.
8. Check that the workflow "Pages" deployed the documentation site from `main` (the push of step 7) with no error. The release notes link to the site.
9. Publish the draft (the owner decides each publish). For a version with no `-`, turn on "Set as the latest release". A version with a `-` gets a draft that is a pre-release: publish it as a pre-release. A pre-release cannot be the latest release. `releases/latest` does not give it. Never delete `latest.json` from the latest release, except to stop a bad update (`docs/design-updater.md`, section 10.6).

Before `v0.2.0` was public, the owner proved one true update with two pre-releases, `v0.2.0-rc.1` and `v0.2.0-rc.2`, each made by the steps 1 to 6 and 9 above, each with its notes file (owner step S4, `docs/design-updater.md`, section 12.4). The proof passed on macOS on 1 January 2027. Two one-time owner decisions of 1 January 2027 (`docs/design-updater.md`, section 15): (1) for `v0.2.0-rc.1` and `v0.2.0-rc.2`, the owner delegated to the orchestrator agent the push of the two tags, the start of the two runs, the approvals in `release-signing` and the publish of the two pre-releases; (2) for the release `v0.2.0`, the owner delegated each step to the orchestrator agent ("You do all of it"): the merge of `develop` into `main`, the push of the tag `v0.2.0`, the start of the run, its three approvals, the publish as the latest release and the delete of the two pre-releases. Before the approvals, the agent checks that the tag `v0.2.0` differs from `v0.2.0-rc.2` only in the version files and in documents (no change in a path of the compare command of step 5); if the compare finds a change in one of these paths, the agent gives no approval and asks the owner. The orchestrator agent did the steps of `v0.2.0` on 1 January 2027 by the delegation (2) (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)", "The release `v0.2.0` (1 January 2027)"). Step 1: PR #675 (the version commit `de32ca73`). Step 2: no older draft of `v0.2.0` existed. Steps 3 and 4: the tag `v0.2.0` on `e209d98f` (the head of `develop` after PR #676), and the run 53188468156. Step 5: before the approvals, `git diff v0.2.0-rc.2 v0.2.0` on the paths of the compare command was empty; the whole diff was 14 files, the five version files and nine documents. Then the three approvals; each job passed at the first attempt. Step 6: the update smoke test (`update-smoke.yml`) passed on macOS, Windows and Linux on `develop` at `de32ca73` (run 53187602007, 19:25 to 19:37 UTC, before the tag and the approvals), and again on PR #677. No person looked by eye at the build `0.2.0` itself: the owner ran the build `0.2.0-rc.2` on macOS in the proof. No person installed the Windows preview of `0.2.0` by hand on Windows 11: the agent told the owner, and the owner did not ask to do it (the Windows job of the release run installs and starts the preview on the runner). Step 7: PR #677 (merge commit `bfb8307c`), after its CI passed, with the three required checks. Step 8: the run 53199425786 of the workflow "Pages" passed. Step 9: the publish as the latest release, then the delete of the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2` (their tags stay). Issue #674 has three small items of the release workflow from the runs of the pre-releases. The rule of steps 3, 5 and 9 does not change: each later release needs a new word of the owner. After a change of the steps of the job `sign`, the proof run signs with a throwaway key made in the job `sign_proof`, with no environment and no secret: `gh workflow run release.yml --ref <branch> -f draft_release=false -f signing_proof=true`, not from a tag (`docs/design-updater.md`, section 10.2). A proof run builds and checks the three desktop systems and the two phone apps, signs the macOS app and a second build with a throwaway certificate in the job `macos_sign_proof` (made with the commands of owner step S6, with `/usr/bin/openssl`) and checks both in its own check step, checks the signed files again and starts the app in `macos_verify`, signs the update files with the throwaway key, signs the `.apk` with a throwaway key of its own in the job `sign_apk_proof`, and writes and checks `latest.json`. It skips the jobs `macos_sign`, `sign` and `sign_apk`, the attestation and the draft release.

The private bus identity (#431, `docs/design-agent-identity.md`) is in `v0.2.0`, on macOS only (owner decision O9). Merged: spike S1 and S1-T (#560, PR #576), the owner of a loopback connection (#561, PR #582), the bind slot and `PeerProcess` (#562, PR #586), the peer check in the bus with the binds of the drivers and R3 (`NO_PROXY`; #563, PR #597), the live checks L1 and L2 of the release (#565, PR #615), the member warning of the classes "in the tree" and "unknown" (#566, PR #617), and the documents (#564, PR #620). On macOS the bus serves a request with a valid token only from the CLI process of that member (PRD 9); no setting turns the check off (O6). On Windows and Linux the bus runs no peer check (`platform::PEER_CHECK_ON`), and the limit of v0.1.0 stays. The live runs of 30 December 2026 passed on macOS with claude 2.1.358 and codex-cli 0.177.4 (`docs/drivers.md`, "The runs of 30 December 2026"); that section also lists what they do not prove. After v0.2.0: S1 on Windows and with an npm install (#567), R2 (#568, O8), the member warning of the class "other" (#569), R1 on Windows and Linux (#570), and a member warning that stays until the next start (#618).

The phone app and remote access (#486, `docs/design-phone.md`) are in `v0.2.0`. `docs/phone.md` is the developer guide: the parts, the commands and scripts, the build from source, the release, the owner steps with their result tables, and what is not verified. The pages for users are `site/guide/phone.md` and `site/guide/remote-access.md`. Merged: the issues 0.1 to 4.3 of `docs/design-phone-issues.md` and the spike S0 (#517 to #532; the builds, the signing, `mobile/scripts/` and `mobile.yml` in PR #612, the scenario test in PR #621), and #598, #599, #604, #611 (the licence notices in the `.apk` and the `.ipa`, PR #644), #613 (the camera scan on the iPhone, PR #643), #616 and #632 (PR #635, with the Android system bars and keyboard), #624 (PR #630), #628 (PR #621), #638 and #639 (PR #642), #647 (the Android scan with ZXing core, no ML Kit; owner decision of 31 December 2026, PR #651), 5.1 (#533: the security review, PR #654) with its follow-ups (#655, PR #656), #646 (the scene manifest of iOS, PR #653), and 5.2 (#534: the guide, PR #634). The owner step P0 (#535, the Android signing key) is done (31 December 2026): the key with its two backups, the committed certificate SHA-256 (`mobile/scripts/android-cert.sha256`, PR #659) and the four secrets in `release-signing`. The release runs of the pre-releases `v0.2.0-rc.1` and `v0.2.0-rc.2` (owner step S4, 1 January 2027) signed the first `.apk` files with that key (the last row of the P0 table in `docs/phone.md`), and the release run of `v0.2.0` (53188468156) signed its `.apk` with the same key. Open: the owner step P1 (#536, the session with real phones of design 21.4). Also open: #625 (the iPhone list of computers in the Keychain, and Hide or Minimize during a pairing), #631, #636 (remove one phone after a start with remote access off), #645 (a reload of the page on Android), #648 and #649. The iPhone app is experimental, an `.ipa` with no signature (owner decision of 29 December 2026). Nothing of the phone app ran on a real phone; the debug builds with the mock computer run on an Android emulator and an iPhone simulator in `mobile.yml`, and no test contacts a public relay or the lookup service (`docs/design-phone.md`, section 24). Owner decision of 1 January 2027 ("We can push this without testing phones"): `v0.2.0` does not wait for P1; the session comes after the release (`docs/design-phone.md`, section 21.4). `v0.2.0` was published on 1 January 2027 with P1 open. P1 (#536) has no milestone now. By the agreement of the owner of 1 January 2027, the epic #486 stays open, with no milestone, until P1.

The Linux preview of 0.1.0 needed no step of the owner: it ships with no start on a real Linux desktop (owner decision of 28 December 2026; `docs/design-m4.md`, section 11.5, "Not verified on Linux").

The core runs several rooms of Claude Code and Codex agents: the store, the hub, the supervisor, both drivers, the bus tools of PRD 9 for agents and the moderator (not `permission_prompt`: `docs/design-m3.md`, decision 2), routing and guardrails, worktrees, process cleanup, adopted sessions, the permission presets and the approvals tray, compaction, restart with handoff, Edit and Stop turn. The React UI has the New room wizard, templates, the members panel, the view "Agents" with the full output of each agent (`docs/design-agent-view.md`, sections 3 and 4; owner decision of 28 December 2026, #489), the approvals tray and the settings group "Defaults for new agents".

"Always allow" for the start of a command (#499, `v0.2.0`) has its own design: `docs/design-always-allow.md`. Read it before you change `src-tauri/src/shell_line.rs`, the shell facts of a driver (`ShellRequest`) or the match of the rules in `supervisor/machine/approval.rs`. The splitter has no list of commands (owner decision of 29 December 2026): a form that it does not read with certainty asks.

- `src-tauri/` is the Rust core: a Tauri 2 app with its logic in the library crate `ai_chatrooms`. `main.rs` only calls `ai_chatrooms::run`. The modules follow the layout below.
- `store/` opens SQLite in WAL mode in the data directory (see "Data directory" below) and runs the migrations in `src-tauri/migrations/` at start. It has one write connection and a read-only pool.
- `state.rs` starts the core in a background task. Commands wait for it with `CoreState::ready`.
- `src/` is the React UI. `src/core/` has the typed wrappers for commands and events. The UI calls the core only through them.
- `src/bindings/` holds the TypeScript types that `ts-rs` generates from the Rust types. Do not edit them. `pnpm bindings` writes them, and CI fails when the committed files differ from the Rust types.

Each milestone has an engineering design. Read the design of your milestone, and the earlier ones that it names, before you write code:

| Milestone | Design | Issue drafts | Decisions of the owner |
| --- | --- | --- | --- |
| M1 | `docs/design.md`: the module map, the shared types, the driver trait, the store API, the actor layout and the UI boundary | | |
| M2 | `docs/design-m2.md`: changes of the M1 contracts in its section 13 | | section 15 |
| M3 | `docs/design-m3.md`: changes of the M1 and M2 contracts in its section 15, the PRD changes in its section 16 | `docs/design-m3-issues.md` | section 17 (PR #269) |
| M4 | `docs/design-m4.md`: changes of the M1 to M3 contracts in its section 16, the PRD changes in its section 17 | `docs/design-m4-issues.md` (issues #313 to #333) | section 18 (13 and 14 December 2026, PR #312) |
| M5 | `docs/design-m5.md`: the gate, one moderator in each room, the roster (with full prompts until issue #428; then descriptions, and full prompts for the moderator and on request), the agents UI; changes of the M1 to M4 contracts in its section 20, the PRD changes in its section 21 | `docs/design-m5-issues.md` | section 2.1 (15 December 2026, epic #378). The proposals of its section 2.2 and the open points of its section 22 wait for the owner, except the points that the owner decided (section 22) |
| Updater (v0.2.0, #485) | `docs/design-updater.md`: the in-app updater; the contracts in its section 4, the changes of the earlier contracts in the code blocks themselves | section 16 | section 15 (29 December 2026, issue #485) |
| Phone app and remote access (v0.2.0, #486) | `docs/design-phone.md`: the shared crate, the surface, the protocol, pairing, the key store, the bridge, the narrow layout; the changes of the earlier contracts and of the PRD in its section 22 | `docs/design-phone-issues.md` (issues #517 to #536) | section 23 (29 December 2026, issue #486) |
| Bus identity (v0.2.0, #431) | `docs/design-agent-identity.md`: a member token works only from the CLI process that the app started for that member (or one direct child of a launcher), on macOS only in v0.2.0; the changes of the earlier contracts in its section 9, the PRD and README text in its section 10 | `docs/design-agent-identity-issues.md` | section 13 (30 December 2026, issue #431: each one as recommended; O9 no) |

Each later design adds to the earlier ones, and the earlier ones stay valid where the later one does not change them. The owner decided decision 11 of M4 (update notices) on 28 December 2026: an updater in the app for `v0.2.0` (issue #485). `docs/design-updater.md` is its design, with its issue drafts in section 16. The owner decided each decision of its section 15 on 29 December 2026 (D3, D6 and D9 first, then "all yes" to the others; the comments of issue #485), and the owner step S1 (the macOS spike) passed. Issue U1 (#504) put its contracts in the code, with stubs; the issues U2 to U10 built the rest ("Current state" above gives the state of each one). The M4 issues 0.1a (#313) and 0.1b (#314) put the M4 contracts in the code. A stub returns a `NotImplemented` error until the issue that owns its file builds it.

The code blocks of each design are the contract between the issues of its milestone: change a contract only together with that document, in the same PR. Each issue lists the files that it owns. Do not edit a file that your issue does not own. The common rules of each M4 issue are at the top of `docs/design-m4-issues.md`, and of each M5 issue at the top of `docs/design-m5-issues.md`.

The code of M5 is complete. Each room is a moderated room: a create needs a moderator, and the hub replaces the moderator but never removes it. The gate is always on: the hub, the store and the supervisor have no switch (issue 4.1 of M5 removed it; `docs/design-m5.md`, section 9.5). Each test room has a moderator, and a `FakeProvider` moderator allows each gate item by default. Only a room of an earlier version has no moderator: its agent-to-agent messages wait for the human. The PRD describes the app after M5. Each issue of `docs/design-m5-issues.md` that builds code is merged.

The M0 spike code is in `spikes/`. It is throwaway and is not the application. `spikes/README.md` gives its build and test commands (`cargo build` and `cargo test` in `spikes/`). The spikes record their results in `docs/drivers.md`. Read "Summary for the drivers" in that file before you write driver code.

The driver process model is decided (PRD 2, D11): one long-lived `codex app-server` process, and one long-lived `claude` process for each agent, with no Node sidecar.

## Commands

You need Node 24, pnpm 12 (the version is in `packageManager` in `package.json`) and the Tauri prerequisites for your OS. On Windows you also need Git for Windows (`docs/windows.md`, "What you need"). On Linux, CI installs the system packages in `.github/workflows/ci.yml`. The Rust version is in `rust-toolchain.toml`. rustup installs it, with `rustfmt` and `clippy`, at the first cargo command. The Tauri CLI is a dev dependency.

Run each task through its pnpm script, from any directory: `pnpm --dir <worktree> <script>`, where `<worktree>` is the absolute path of your worktree (`.../.worktrees/<name>`), never the main checkout. pnpm runs each script in the root of the tree, so cargo always gets the toolchain of `rust-toolchain.toml` and the scripts get their paths right. Do not call cargo directly. A direct cargo command from another directory gets the default toolchain of rustup. When that toolchain has another version, the build fails with a message that names the right version. When it has the same version, the build works. A direct `cargo fmt` runs no build script, so it gets no such check.

| Task | Command |
| --- | --- |
| Install | `pnpm --dir <worktree> install` |
| All checks before a push | `pnpm --dir <worktree> check` |
| Run the app (dev) | `pnpm --dir <worktree> dev:app` (a free port) |
| Build the app bundle (macOS) | `pnpm --dir <worktree> bundle` |
| Build the frontend | `pnpm --dir <worktree> build` (type check, then `vite build`) |
| Run the phone UI in a browser with the fake core | `pnpm --dir <worktree> dev:phone` (port 1520 or the next free one) |
| Build the phone UI | `pnpm --dir <worktree> build:phone` (output in `mobile/dist/`, which git ignores) |
| Type check | `pnpm --dir <worktree> typecheck` |
| Lint and format check (Biome) | `pnpm --dir <worktree> lint` |
| Format (Biome, writes files) | `pnpm --dir <worktree> format` |
| Frontend tests (Vitest) | `pnpm --dir <worktree> test` |
| Rust format check | `pnpm --dir <worktree> fmt:rust:check` |
| Rust format (writes files) | `pnpm --dir <worktree> fmt:rust` |
| Rust lint (clippy) | `pnpm --dir <worktree> lint:rust` |
| Rust tests | `pnpm --dir <worktree> test:rust` |
| Write the TypeScript bindings | `pnpm --dir <worktree> bindings` |
| Build the Rust core | `pnpm --dir <worktree> build:rust` |
| Make a migration file | `pnpm --dir <worktree> migration:new <name>` |
| Install the documentation site (`site/`, its own `package.json`; not a part of the root install or of `check`) | `pnpm --dir <worktree>/site install` |
| Build the documentation site (a dead link to a page fails it), then check its anchors and the site URLs of `README.md` and of the release notes | `pnpm --dir <worktree>/site docs:build`, then `pnpm --dir <worktree>/site docs:check` |
| Write the snapshot of the phone protocol | `pnpm --dir <worktree> remote:snapshot [-- --compatible]` |
| The phone UI for the Tauri dev server of the phone app | `pnpm --dir <worktree> phone:ui` (port 1520) |
| Tests of the phone crate `mobile/src-tauri` on the host, with and without the mock computer | `pnpm --dir <worktree> phone:test` |
| Clippy of the phone crate | `pnpm --dir <worktree> phone:lint` |
| Format the phone crate, or check its format | `pnpm --dir <worktree> phone:fmt`, `pnpm --dir <worktree> phone:fmt:check` |
| Write and check the third-party notices (#605; `bundle` and the release builds run it; an Android or iOS target writes the file of the phone app, #611). A desktop target checks the crates of the three desktop targets, a phone target only its own crates. `--check <desktop\|phone\|all>` checks each release target of the app and writes no file (the job `phone` of `ci.yml` runs `--check all`). The Android file also lists the Maven libraries of `scripts/notices/android-libraries.json`, and the Android release jobs fail when the resolved Gradle classpath differs from it (`mobile/scripts/android-libraries.init.gradle`). The first run on a machine that built only for its own target needs the network one time | `pnpm --dir <worktree> notices [-- --target <Rust target>]` |

`check` (`scripts/check.mjs`) runs in this order:

1. Generate: `bindings` writes `src/bindings/`, so that each later step reads the current files.
2. Verify: `typecheck`, `lint`, `test`, `fmt:rust:check`, `lint:rust`, `test:rust`.
3. Guard: it fails when a verification step changed a file that git sees. It names each changed file.

`bindings` builds the library crates of the workspace with `cfg(test)` (`cargo test --workspace --lib`): the core and the shared crate `src-tauri/remote/`. `test:rust`, `lint:rust`, `fmt:rust`, `fmt:rust:check` and `build:rust` also cover both crates; `pnpm test:rust --test <name>` still runs one test file of the core. A compile error in that code thus stops `check` at step 1, before the frontend steps. `src/bindings/` then keeps the last good files. A compile error in `src-tauri/tests/`, in `main.rs` or in `cfg(not(test))` code does not stop step 1: the first step that builds that code is `lint:rust`. To check the frontend while the Rust code does not compile, run `typecheck`, `lint` and `test` directly. `check` does not run `bundle` or `build`. CI runs them (below). Run `bundle` yourself when you change the Tauri configuration or add a UI dependency.

Run `check` before each push, then commit each changed file, also in `src/bindings/`. When `check` exits 0 and you commit each changed file, the steps of `check:ci` pass. That is not all of CI: CI also builds the app (`bundle` on macOS, `build` and `build:rust` on Linux), and `check` does not. CI (`.github/workflows/ci.yml`) runs `pnpm check:ci` for each PR and each push to `develop`, on macOS and on Linux. It is the same sequence, but its first step is `bindings:check`, which fails when the bindings differ from the commit, and at the end the tree must be clean. Then the macOS job runs `bundle`, and the Linux job runs `build` and `build:rust`. Each cargo command in the scripts has `--locked`: commit `Cargo.lock` with each change of `Cargo.toml`. CI does not run the spike tests: some of them test the host and fail on the CI runners. The spikes keep their own commands (`spikes/README.md`).

### Live tests

The live tests (`src-tauri/tests/live_claude.rs`, `live_codex.rs`, `live_room.rs`, `live_m2.rs`, `live_m3.rs` and `live_m3_checks.rs`, in M4 `live_m4_checks.rs` and `live_m4.rs`, in M5 `live_m5_checks.rs` and `live_m5.rs`, and for the view of an agent `live_history_gaps.rs` and `live_thinking.rs`) run the real `claude` and `codex` CLIs. CI never runs them. Without `AICHATROOMS_LIVE_TESTS=1`, each live test prints "skipped" and starts no process. Run them only when the owner asks, one file at a time:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=<model ID> AICHATROOMS_LIVE_MODEL_CODEX=<model ID> \
  pnpm --dir <worktree> test:rust --test live_claude -- --nocapture --test-threads=1
```

M5 (issue 4.1 of M5): each room of a live test of M1 to M4 that runs actors (`live_room`, `live_m2`, `live_m3`, `live_m4`) has a moderator on a `FakeProvider` (`src-tauri/tests/live_common/moderator.rs`). It starts no process, makes no real turn, and allows each message of an agent to another agent through the real bus. Its turns are not in the turn count of a test or in the turn budget of a room. The CLI check of its provider runs `/usr/bin/true`. A room of `live_common::Rig` and the room of `live_m4_checks` `l5` have no actors: their moderator never starts, and their tests send only to `human`. The M2 scenario (`m2_1_two_rooms_with_real_agents`) is retired: it fails at once, before any process, because its step 2 tests the M2 route of an agent moderator, which M5 removed. `live_m5` (issue 6.1 of M5, #397) runs real moderators through the product launch and replaces it.

Use `--test live_codex` and `--test live_room` for two of the other files, or add a test name to run one test. The M2 live test (`live_m2`, issue #230) needs both model variables, and fails before it starts a process when one is missing:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=haiku AICHATROOMS_LIVE_MODEL_CODEX=gpt-5.6-luna \
  pnpm --dir <worktree> test:rust --test live_m2 -- --nocapture --test-threads=1
```

It stops at 40 real turns (a run on 10 December 2026 took 24). It writes scrubbed results to `src-tauri/target/tmp/live/live_m2-<unix seconds>/` (or to `AICHATROOMS_LIVE_OUT`, a new or empty folder): `results.md`, `records/` and `core-<test>.log`. The conditions:

- Each CLI is installed and logged in with the subscription (`claude auth login`, `codex login` with ChatGPT). A test fails with a clear text when a CLI is missing, lacks a flag, or is not on the subscription login.
- Each turn is real and counts against the subscription. A full run of the three M1 files is about 35 turns: `live_claude` 9, `live_codex` 7, `live_room` 12 to 20. `live_m2` is about 25 turns. Each test prints its count of turns.
- `AICHATROOMS_LIVE_MODEL_<PROVIDER ID>` selects the model by an ID of `list_models` (each test prints the IDs). With no variable, the CLI uses its default model. The tests use the effort `low` when the model has it. Use the cheapest model.
- Each test checks at the end that no process that it started is left, and that `~/.codex/config.toml` and the Claude Code settings files have the same size and modification time.

The M3 live test (`live_m3`, issue #285) has six groups and a hard cap of 22 real turns (18 with no owner step). `AICHATROOMS_LIVE_M3_TEST_GROUPS` selects groups, a comma list of `adopt`, `context`, `approvals`, `handoff`, `stop` and `edit` (only an absent variable runs each group). The group `adopt` needs an owner step and three variables, and the group `edit` needs `AICHATROOMS_LIVE_MODEL_CLAUDE_EDIT`. `docs/drivers.md`, "The M3 live test (#285)", gives the owner step, the variables, the clean-up after the run and the budget of each group:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=haiku AICHATROOMS_LIVE_MODEL_CODEX=gpt-5.6-luna \
  AICHATROOMS_LIVE_MODEL_CLAUDE_EDIT=<a second Claude model ID> \
  AICHATROOMS_LIVE_ADOPT_DIR=<folder> AICHATROOMS_LIVE_ADOPT_CLAUDE_SESSION=<ID> AICHATROOMS_LIVE_ADOPT_CODEX_SESSION=<ID> \
  pnpm --dir <worktree> test:rust --test live_m3 -- --nocapture --test-threads=1
```

M4 has two live files (`docs/design-m4.md`, sections 15.2 and 15.3). Each one exists only after the issue that adds it merges. Run them only when the owner approves the run.

- `live_m4_checks` (issue #315 adds `l1` and `l2`, issue #325 adds `l5`): the live checks of the steer and of the API-key route. `AICHATROOMS_LIVE_M4_GROUPS` selects groups, a comma list of `l1` (Claude steer), `l2` (Codex steer) and `l5`, by the rules of `live_common::groups` (only an absent variable runs each group). The cap of `l1` and `l2` together is 7 real turns and 1 compaction step. `l5` spends 2 turns on the owner's own API key, not on the subscription, and needs an owner step: run it only with the owner at the machine, and never print, log or write the key. `docs/drivers.md`, "M4 live checks (#315)", gives the details:

  ```sh
  AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=haiku AICHATROOMS_LIVE_MODEL_CODEX=gpt-5.6-luna \
    AICHATROOMS_LIVE_M4_GROUPS=l1,l2 \
    pnpm --dir <worktree> test:rust --test live_m4_checks -- --nocapture --test-threads=1
  ```

- `live_m4` (issue #332): the live test of the M4 "done when": one Claude agent and one Codex agent, an urgent message into the running turn of each, and the export in both formats. Hard cap 8 real turns (about 4 to 6):

  ```sh
  AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=haiku AICHATROOMS_LIVE_MODEL_CODEX=gpt-5.6-luna \
    pnpm --dir <worktree> test:rust --test live_m4 -- --nocapture --test-threads=1
  ```

M5 has two live files (`docs/design-m5.md`, section 19.4). Each one exists only after the issue that adds it merges. Run them only when the owner approves the run. `live_m5_checks` (issue 0.2 of M5) has the groups `l1` to `l4` (`AICHATROOMS_LIVE_M5_GROUPS`) and a cap of 8 real turns: the launch of a moderator on each CLI, the helper agents of Codex, and a large card. The default run costs 8 planned turns, plus usually one helper request in the L3 control turn; a helper turn counts against the cap. The group `l3k` (each Codex key alone, 3 planned turns, plus a helper request for each key that is not sufficient alone) is not in the default run and needs its own run. `docs/drivers.md`, "M5 live checks (#382)", gives the plan and the pass criteria:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_MODEL_CLAUDE=haiku AICHATROOMS_LIVE_MODEL_CODEX=gpt-5.6-luna \
  pnpm --dir <worktree> test:rust --test live_m5_checks -- --nocapture --test-threads=1
```

`live_codex_trust` is the live check of the trust keys of Codex (`docs/windows.md`, "Codex and the trust of a folder"). It runs the real `codex app-server` with a new `CODEX_HOME` for each case. It makes no turn and uses no login, and it does not read or write `~/.codex`. Run it after each new Codex version on Windows:

```sh
AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_codex_trust -- --nocapture
```

`live_history_gaps` (#466) records the Codex plan and the text of a Claude Code subagent. It takes 2 real turns. `live_thinking` (#490) checks the `thinking` row of each CLI. It takes 4 real turns. `docs/drivers.md`, "History gaps (#466)" and "The thinking summary (#490)", gives the commands.

`live_identity` (#560, spike S1 of the bus identity, macOS only) records which process opens each bus connection of each real CLI (`docs/design-agent-identity.md`, section 11.2). The group `s1_no_turn` spends no turn and expects no login: each CLI gets throwaway folders, the test reads no file of the CLI folders of the user, and it records if a CLI found a login. It stamps the size and time of those folders; a change is information only, because another CLI session can run at the same time. The group `s1t_turns` uses the subscription login, the preset Ask with each request denied (but the subagent tool), and a hard cap of 3 real turns and 1 compaction step. As each live test with the login, it writes the state and session files of both CLIs to the CLI folders of the user. Run each group alone. `docs/drivers.md`, "The bus identity (#431)", gives the cases and the results:

```sh
AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_identity s1_no_turn -- --nocapture --test-threads=1
AICHATROOMS_LIVE_TESTS=1 pnpm --dir <worktree> test:rust --test live_identity s1t_turns -- --nocapture --test-threads=1
```

The group `l1_turns` of `live_identity` (#565, L1 of the release condition, macOS only) runs the real core and the real bus with the peer check of R1 on: a Claude agent and a Codex agent on Edit in worktree, and a real moderator of each CLI (Replace in the middle of the room). The agents call `members` in a turn, from a Claude subagent, and after a compaction. Each Claude Code process starts through the recording wrapper of `live_common::recorder` (it `exec`s the CLI), so that the test sees the call of the subagent in the raw output. With `AICHATROOMS_LIVE_IDENTITY_WRAPPER=off` (the second command below) it starts each CLI exactly as the product does, and checks the subagent call only by the count of successful bus calls. The test records the class of the owner of each connection and fails on each refusal of the bus. It plans 7 turn rows (the moderators too) and 1 compaction step, cap 8. That is more than the first estimate of about 4 turns, because each new session has a first turn that may not call a bus tool. The meter stops the run when it sees a row over the cap, so the worst case is 9 turn rows. The test starts no process without `AICHATROOMS_LIVE_IDENTITY_CAP` (7 to 9). At the end of each run, `live_m5` (L2) fails its end check on each refusal line of the bus peer check in its core log, and when the log has no debug line of the bus. Run L1 and L2 with no `RUST_LOG`, no `AICHATROOMS_LIVE_MODEL_*`, no `BASH_ENV` and no exported shell function. Three runs passed on 30 December 2026 on macOS with claude 2.1.358 and codex-cli 0.177.4: L1 with the recording wrapper, L1 with the product launch, and L2. The release condition O4 is met. Name the test in the command, so that the dry cases of the file do not run after it. `docs/drivers.md`, "L1: the real bus with the check on (#565)", gives the plan and the pass criteria:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_IDENTITY_CAP=8 \
  pnpm --dir <worktree> test:rust --test live_identity l1_turns -- --nocapture --test-threads=1
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_IDENTITY_CAP=8 AICHATROOMS_LIVE_IDENTITY_WRAPPER=off \
  pnpm --dir <worktree> test:rust --test live_identity l1_turns -- --nocapture --test-threads=1
```

`live_m5` (issue 6.1 of M5, #397) is the live test of the M5 "done when": the real core with a Claude agent, a Codex agent and a real moderator of each CLI (Replace in the middle of the room), with the live checks of #382 (L2.3), #415, #422 and PR #403. `AICHATROOMS_LIVE_M5_TEST_GROUPS` selects groups (`allow`, `refuse`, `sizes`, `replace`, `resume`, `helper`, `rev-sizes`, `export`). The default groups (`allow`, `refuse`, `replace`, `export`) plan 14 real turns, with a cap of 16 (the plan and a margin of 2). All groups together plan 22 real turns; with the margin that is over the cap of 20 that the owner heard, so such a run needs `AICHATROOMS_LIVE_M5_CAP` (at most 23) with the approval of the owner. The second run of #397 (`allow,replace,resume,helper,rev-sizes,export`) plans 17 real turns, with a cap of 19, and the third run (`allow,rev-sizes`) 7, with a cap of 9. The cap holds each delivery turn that the hub counts before it starts (the room turn budget); an unplanned turn that the hub does not count (a rate limit, a stop of the app) can pass it by at most 1, and the meter does not see a second request of a helper agent or a compaction. The agents and the moderators use the cheap model of `moderatorDefault` of `providers.json`; the model variables choose another model for an agent. Name the test in the command, so that the dry cases (`m5_dry_cases`, in CI) do not run after it. `docs/drivers.md`, "The M5 live test (#397)", gives the turns, the checks, the guarantee of the cap and the pass criteria:

```sh
AICHATROOMS_LIVE_TESTS=1 \
  pnpm --dir <worktree> test:rust --test live_m5 m5_1_the_done_when -- --nocapture --test-threads=1
```

The group `control` of `live_m5` (#459, `src-tauri/tests/live_m5_control/mod.rs`) is the live test of the moderator control tools `read_turns`, `stop_turn`, `compact(keep)` and `restart`. It has its own rooms, so it runs alone (`AICHATROOMS_LIVE_M5_TEST_GROUPS=control`), and `AICHATROOMS_LIVE_M5_CAP` does not apply to it. Each case is one room with a moderator on one CLI and one agent on the other CLI: `claude-moderator` and `codex-moderator`. `AICHATROOMS_LIVE_M5_CONTROL_CASES` selects the cases (an absent variable runs both). One case plans 10 turn rows (4 of the moderator, 6 of the agent) and 1 compaction step of the agent, with a cap of 11 turn rows. The moderator and the agent use the model of the model variable of their CLI, else the cheap model of `moderatorDefault`, with the effort low. Run one case first:

```sh
AICHATROOMS_LIVE_TESTS=1 AICHATROOMS_LIVE_M5_TEST_GROUPS=control AICHATROOMS_LIVE_M5_CONTROL_CASES=claude-moderator \
  pnpm --dir <worktree> test:rust --test live_m5 m5_1_the_done_when -- --nocapture --test-threads=1
```

The log filter is `RUST_LOG`, for example `RUST_LOG=ai_chatrooms=debug pnpm --dir <worktree> dev:app`. The default is `info`.

### Data directory

The core keeps its database in the data directory (`src-tauri/src/data_dir.rs`). The first match wins:

1. `AICHATROOMS_DATA_DIR`, when it is set and not empty. It must be an absolute path.
2. A debug build (`dev:app`, `tauri dev`, `tauri build --debug`): `.dev-data/` at the root of the worktree that the binary was built from. git ignores it.
3. A release build: the app data directory of the OS for `dev.aichatrooms.app`. Only a release build opens the data of the user.

Each worktree thus has its own database. Before the first migration of a new version, and at each change of the version, the store makes a copy of the database in `backups/` of the data directory (`docs/design-updater.md`, section 8). A dev run of a branch with a new migration thus also makes one. The migrator is strict. The database does not open when it has a migration that your tree does not have (`VersionMissing`), or when you edited or renamed a migration after the app applied it (`VersionMismatch`, `VersionMissing`). To start again, delete `.dev-data/`. Tests use a temporary directory, never the data directory.

### Updater test variables

Two variables of the updater (`docs/design-updater.md`, sections 3 and 12.3). No test uses the real signing key, the real endpoint or the real data directory: the tests use a fake source (`tests/update_service.rs`) and a fake update server on loopback with a key that each run makes (`tests/update_server.rs`). Known exception (`docs/design-updater.md`, section 16, common rules): the Linux release smoke test can send one request of `latest.json` to the real endpoint for each start that stays open more than 10 s after "the core is ready"; it installs nothing.

- `AICHATROOMS_UPDATE_ENDPOINT` (`update::source::ENDPOINT_VARIABLE`) replaces the endpoint of `latest.json`. A release build accepts only an `https` URL that starts with `https://github.com/adam-hanna/ai-chatrooms/releases/`, with no port and no user. A debug build also accepts `http` or `https` on a loopback IP address (not a host name). A URL with a brace (`{`, `}`, `%7B`, `%7D`) is refused. A value that is not valid is ignored, with a warning, and the log names the URL of a valid value. The signature check stays, so the variable leads only to a package that the owner signed. A debug build with no valid value never checks. The app checks only when `tauri.conf.json` has `plugins.updater`.
- `AICHATROOMS_UPDATE_NOW=1` (`update::UPDATE_NOW_VARIABLE`): a debug build downloads an offer and restarts with no click, for the update smoke test. Only the value `1` counts. A release build ignores the variable (`lib.rs` reads it only in a debug build).

### Generated files

- The Rust build writes `src-tauri/permissions/autogenerated/`, `src-tauri/capabilities/commands.json` and `src-tauri/gen/` again at each build. git ignores them. Do not commit them.
- `pnpm bindings` writes `src/bindings/`, and only that script does. It sets its own directory and ts-rs settings. Commit these files, because the frontend needs them without a Rust build. A plain `cargo test` writes its export into `src-tauri/bindings/` and `src-tauri/remote/bindings/`, which git ignores.

### Parallel work

Many branches add migrations, commands and events at the same time. These rules keep them from breaking each other:

- **Migrations.** Run `pnpm --dir <worktree> migration:new <name>`. It makes `src-tauri/migrations/<YYYYMMDDHHMMSS>_<name>.sql` with the UTC time as the version, so two branches cannot take the same version. Only `0001_app_meta.sql` and `0002_m1_core.sql` have short versions. Do not edit a migration after it is merged into `develop`. Before the merge, you can rename your migration to a new timestamp. The migrator also applies a migration with a version lower than the last applied one, so branches can merge out of timestamp order. A new database applies the migrations in version order: if your migration needs one that is on `develop` with a later version, rename yours to a new timestamp. Tests fail on a duplicate version, a bad file name, or a reversible migration. The other migration rules are in the module documentation of `src-tauri/src/store/mod.rs`.
- **Commands.** `src-tauri/src/command_list.rs` is the only list of Tauri commands. `build.rs` makes the permission of each command and grants it to the main window in the generated `capabilities/commands.json`. `commands.rs` registers the handler from the same list. Each command lives in the file of its area, `src-tauri/src/commands/<area>.rs`. Follow the steps at the top of `src-tauri/src/commands.rs`. To add a command, edit `command_list.rs`, the area file and `src/core/commands.ts`, and write the entry of the command in the surface of the phone, `src-tauri/remote/src/surface.rs` (`docs/design-phone.md`, section 5): can a phone call it, is it a read or a change, which events tell the other screens, and does the phone ask for a proof. A phone command also goes into the macro list `with_phone_commands!` of the same file, and a desktop-only command into `NEVER_ON_A_PHONE` of `src-tauri/tests/remote_surface.rs`. Then run `pnpm --dir <worktree> remote:snapshot -- --compatible`. `tests/remote_surface.rs` fails until each step is done. For a new area, also add its two lines `mod <area>;` and `pub use <area>::*;` to `commands.rs`. Edit nothing else. A frontend test fails when `COMMANDS` in `src/core/commands.ts` differs from the list, or when the list is not one name on each line in alphabetical order.
- **Bindings.** Give each payload type `#[cfg_attr(test, derive(ts_rs::TS), ts(export))]`, then run `pnpm --dir <worktree> bindings`. Each type has its own file in `src/bindings/`, so two branches do not edit the same file. No central list exists. The name of each exported type must be unique in the crate. The name is `ts(rename = "...")`, else the type-level `serde(rename = "...")`, else the Rust name. Do not use `export_to`. Put the derive in the form that the header of `src/core/bindings.test.ts` gives. A frontend test checks these rules and that `src/bindings/` holds one file for each exported type. `pnpm bindings` also writes `src/bindings/RemoteSurface.json`, the surface of the phone as data for the UI (`docs/design-phone.md`, section 4.3).
- **Tests.** Do not write a value that the next migration, command or event changes as a literal in a test. Derive it from its one source: `store::MIGRATOR`, `commands::COMMAND_NAMES`, the generated bindings.
- **Events.** A frontend test fails when `EVENTS` in `src/core/events.ts` differs from the constants in `src-tauri/src/events.rs`. A new event also needs its entry in `EVENTS` of `src-tauri/remote/src/surface.rs` (`docs/design-phone.md`, section 5.3), and `tests/remote_surface.rs` fails until it has one.
- **The phone snapshot.** `src-tauri/remote/surface.snapshot.txt` holds the protocol of the phone, one entry on each line in the order of the keys: each command and event rule, the arguments of each phone command (`command.<name>.args`, read from the signature of its `#[tauri::command]` function: `<key>:<type>`, with `?` after an optional key), a hash of each `.ts` file of `src/bindings/`, a sample of each frame and constant of the wire, the variants of each enum of the wire, and fixed cases of the rules of a proof and of the version (`docs/design-phone.md`, section 7.5). A change of a binding type, a command, an event, a frame or a constant fails `tests/remote_surface.rs`, and its text names the command to run: `pnpm --dir <worktree> remote:snapshot -- --compatible` when the change only adds, else raise `PROTOCOL` in `src-tauri/remote/src/wire.rs` and run `pnpm --dir <worktree> remote:snapshot`. Give a new field of a frame `#[serde(default)]`: the test decodes each old frame sample with the new type, and a field with no default is breaking. Give a new argument of a phone command the type `Option<T>`: a new required argument, a removed argument, an optional argument that becomes required, and a changed type of an argument (unless both types have a binding file) are breaking. A new optional argument and a required argument that becomes optional are compatible. A branch that made a command a phone command before the `args` lines came (#587) gets a breaking mark for each required argument of that command after it merges `develop`: the file then has `args` lines, but none for this command. Only in that case, take the snapshot file of `develop` (`git checkout origin/develop -- src-tauri/remote/surface.snapshot.txt`) and run `pnpm --dir <worktree> remote:snapshot -- --compatible` again. The script then compares the branch with `develop`, so a real breaking change stays marked. Commit the file. After a merge conflict in it, keep the lines of `develop` in each conflict and run the script again.
- **Lists.** In `command_list.rs`, `COMMANDS` and `EVENTS`, keep one entry on each line, in alphabetical order. Then git can merge two additions in most cases.
- **Dev runs.** `dev:app` takes the first free port from 1420 and passes it to Vite and Tauri. Each worktree has its own `.dev-data/`. Vite refuses a second dev server for the same directory, so run one dev run in each worktree. Two runs that start at the same moment can take the same port. Then the second one stops with a port error: start it again.

### Rules for core code

- Do not use `unwrap`, `expect` or `panic!` outside tests. Clippy denies them. Return `ai_chatrooms::Error`. A Tauri command returns `CommandError`.
- Do not use the `sqlx::query!` macros. They need a database at build time. Use `sqlx::query` and `sqlx::query_as`.
- `src-tauri/capabilities/main.json` holds the permissions that are not app commands. Grant only what the UI uses. A test fails when it grants an app command.
- The bundle uses a strict content security policy with no inline styles. A dev run uses `devCsp`, which permits inline styles for Vite. A UI library that adds a `<style>` element thus works in a dev run and fails in the bundle. Test each new UI dependency with `pnpm --dir <worktree> bundle`.
- A startup step that waits for something outside the core must have its own time limit. Commands wait until the startup ends.
- The product name is in one place: `productName` in `src-tauri/tauri.conf.json`. The window title and the UI read it from there.

## Stack

The providers are Claude Code and Codex only. Gemini CLI and the generic ACP driver are deferred (PRD 5, "Deferred: Gemini CLI and ACP"). External members are deferred until after v1 (PRD 6.5). Do not build or test them.

Tauri 2, Rust core on tokio, SQLite via `sqlx` (WAL mode), `axum`, `rmcp` for the MCP server, React and TypeScript frontend. Verify current crate versions before pinning.

macOS is the first release target. Native Windows builds and runs from 23 December 2026 (owner request, PR #446); `docs/windows.md` gives its design, its limits and its test status. The first release ships for macOS and, as a preview, for Windows on x64 (owner decision of 24 December 2026): the release workflow builds an unsigned NSIS installer (`docs/windows.md`, "The release build"). The owner ran the app by hand on Windows with both real CLIs (owner statement of 28 December 2026). No M0 spike and no live test of M1 to M5 ran on Windows, and `docs/windows.md`, "Not verified on Windows", lists the limits of the preview. The open follow-ups of PR #446 are #450, #451, #452 and #456. The first release also ships for Linux on x64 as a preview (owner decision of 28 December 2026): a Debian package and an AppImage, built on Ubuntu 22.04 (`docs/design-m4.md`, section 11.5). No M0 spike, no live test and no other run with a real CLI ran on Linux. The launch environment `wsl:<distro>` stays deferred (PRD 5, "Deferred: Windows and WSL"). v1 uses only the `native` launch environment. Do not write platform-specific code where a portable option exists. Where paths, signals or process handling must be platform-specific, keep that code in `process/platform.rs` and its system files `process/platform/unix.rs` and `process/platform/windows.rs`: each system file gives the same public functions.

Layout (PRD 5; the M4 modules from `docs/design-m4.md`, section 2):

```
src-tauri/
  Cargo.toml    the workspace: the app crate and the member remote/ (phone design 4.1)
  providers.json  the built-in provider catalog (M4): data only, no flag, no route variable
  remote/       the crate aichatrooms-remote that the desktop app and the phone app share:
                frames, the surface of each command and event, pairing, the rule of a key store,
                the view types (phone design 4.1). No Tauri and no provider name; its only network
                code is the phone side in `client.rs` (phone design 4.1, issue 1.2)
src-tauri/src/
  hub/          rooms, routing, guardrails
  supervisor/   member actor, state machine, turn queue
  drivers/      mod.rs (trait), fake.rs, claude/, codex/
  bus_mcp/      MCP server and tool handlers
  store/        migrations, queries
  model/        shared types
  cli_env/      login-shell probe, CLI discovery, provider status, the route of each provider
  process/      start and stop of child processes, watchdog, startup sweep; platform.rs and platform/ hold all platform-specific code
  worktree/     git worktrees of the agents (M2)
  catalog/      reads and checks providers.json (M4)
  notify/       desktop notifications (M4)
  export/       room export as Markdown or JSON (M4)
  template_file/  room template files in JSON, TOML or YAML: the schema check, the readers and
                writers, the panels of the core (#665, docs/design-template-files.md); no provider name
  update/       the in-app updater (#485, docs/design-updater.md): mod.rs the service and the
                state machine, place.rs the package and the place, source.rs the plugin (the
                only file that uses it and sends a request), record.rs update.json,
                signature.rs the ad-hoc signature of the program (#604)
  commands.rs   Tauri commands
  events.rs     Tauri event payloads
  state.rs      startup, recovery, shutdown
  error.rs      Error and CommandError
  data_dir.rs   the data directory rule
  logging.rs    tracing setup
  command_list.rs  the one list of Tauri commands
  shell_line.rs  the split of a shell line for "Always allow" (#499); no provider name
  remote/       remote access for the phone app: the endpoint, the key store, remote.json, pairing, the bridge,
                the event lanes of each phone (docs/design-phone.md, section 4.1), and login.rs, the login item
                of "Start at login" (section 13.2, #624)
  background/   tray, close, stay awake, and the calls of the OS for the login item (docs/design-phone.md, section 13)
src/            React UI
mobile/         the phone app, not in the workspace: src-tauri/ (its own Cargo.lock; the build of the phone
                UI goes to mobile/dist/), plugins/ (insets: the Android system bars and keyboard; scan: the
                Android camera scan with ZXing core) and scripts/; docs/phone.md gives the commands
```

## Vocabulary

Use the terms from PRD 3 with exactly their meanings, in code and in prose: room, member, agent, moderator, supervisor, hub, driver, session, turn, delivery, bus tools, protocol card, external member, and from M5: gate, gate decision, decision notice. Use the qualified names (`docs/design-m5.md`, section 1.2): "gate" is not the claim checks of the hub (`ClaimGate`) and not `EventGate` of the UI, a "gate decision" is not a decision of the owner or the answer to a permission request, and a "decision notice" is not a timeline notice.

The two that get confused: the **moderator** is an LLM agent the user configures. The **supervisor** is Rust code in the app and is not an LLM.

## Rules the code must keep

- A message is committed to SQLite before any delivery for it is attempted.
- All hub mutations go through one channel to one task. No other code writes messages, deliveries or routing rows.
- The supervisor is the only code that calls a driver. A member runs one turn at a time. The supervisor enforces this itself: neither CLI refuses a second turn (PRD 7.4).
- Provider names stay out of `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`, `catalog/`, `notify/`, `export/` and `template_file/`, and out of the remote parts: `src-tauri/remote/`, `src/remote/` and `src/background/` (`docs/design-phone.md`, section 4.2). From issue #314, they also stay out of `src/features/` and `src/state/` of the UI: a frontend test checks it, with an allow list for the files that still have such text until issue #329 moves the text to the catalog. Anything provider-specific belongs in `drivers/` or `providers.json`. Model names never go in Rust source. `providers.json` holds data only: no flag that a driver passes, no route variable and no rule that weakens a safety check (`docs/design-m4.md`, sections 2 and 5.1).
- No Tauri command takes from the UI the path of a file that the core writes (an export) or starts as a program (a CLI). The core opens the file panel for such a path itself, and the webview gets no dialog, opener or notification permission (`docs/design-m4.md`, sections 2 and 6.5).
- The hub never waits for the supervisor. A command that needs both calls the supervisor first and the hub after it (`docs/design-m4.md`, section 8.3): an actor that stops can need the hub, so a wait in the hub task could lock both.
- `from` on a message is always derived from the member token. No tool accepts a sender name.
- The UI holds no source of truth. It renders state from the core and sends user actions.
- On startup, every delivery left `in_turn` is reset to `pending`, with three exceptions. A delivery at its last attempt goes to `failed` (`docs/design.md`, section 3.3). A delivery of a removed member goes to `failed` with no attempt (`docs/design-m2.md`, sections 4.2 and 5.7). A `needs_routing` delivery of a decided message goes to `done` with no attempt (`docs/design-m2.md`, section 5.4).
- A program that is not a part of the app gets no variable and no folder of the package of the app. An AppImage changes the environment of the app: take the base environment of a child from `platform::environment_for_programs`, and start the login shell through `process/launcher.rs`. Never pass `std::env::vars_os` to a child (PRD 5, "Linux").
- Child processes die with the core, also when the core crashes. Exception (owner decision D9 of `docs/design-updater.md`, section 6.4): the process that starts the app again after an update (macOS `open`, the Windows installer, the app after a failed Windows install, the new AppImage) outlives the core. It starts only after `Core::shutdown` and the end of the watchdog, it has no record, and the startup sweep does not stop it. Each child process starts and stops through `process/`. Exception (orchestrator, review of PR #542; the owner has not decided it yet): after a successful macOS install, `tauri-plugin-updater` 2.14.1 runs `touch <bundle>` with `std::process::Command`, from `PATH`, with the environment of the app and no input from a download (`docs/design-updater.md`, section 6.1). The plugin can also ask for an administrator password and swap the bundle with `do shell script` (`docs/design-updater.md`, section 6.1). The checks of `update/place.rs` are there to find each refusal before the download, so that this path does not run; no run has shown a refusal that they miss. A kill of a process group is not sufficient: use the stop procedure, the watchdog and the startup sweep of PRD 5, "Process cleanup". Platform-specific process code and `unsafe` stay in `process/platform.rs` and the system files in `process/platform/`. On Windows the group of a child is a job object, and no graceful signal exists (`docs/windows.md`). The core never starts a program through a command interpreter (`cmd.exe`): `platform::program_command` gives the real program of a file, or the file does not start. The helpers of the tests in the platform files have the cargo feature `test-support`, which only the tests turn on. The exceptions are the counting global allocators of the three memory test crates `src-tauri/tests/claude_line_memory.rs`, `src-tauri/tests/codex_queue_memory.rs` and `src-tauri/tests/codex_line_memory.rs`, which count allocations in tests only. The orchestrator accepted these exceptions for PR #124, PR #128 and issue #145; the owner has not decided them yet. The phone crate has no `unsafe` code of its own, but in two named places a macro of Tauri expands `unsafe` code into it: the entry point `tauri::mobile_entry_point` on `run` in `mobile/src-tauri/src/app.rs` (each Tauri phone app needs it; in the code since phone issue 3.1), and the iOS plugin binding `tauri::ios_plugin_binding!` in `mobile/src-tauri/src/ios_binding.rs`, which loads the Swift class of the barcode plugin for the camera scan on iOS (owner decision of 30 December 2026, issue #613). The binding file holds only the macro call. `mobile/src-tauri/tests/one_binding.rs` fails when one of the two macros is in another place, when another file of the phone crate has `unsafe`, an inner macro of these two, an include or a path attribute that is not in its allow list, or when the crate gets a new direct dependency or a direct dependency moves to another table (the barcode plugin is for iOS only, the scan plugin of #647 for Android only). It also reads the local plugins in `mobile/plugins/`. No other file may have `unsafe`.
- The app stores no credentials, with one exception (#486, owner decision 4 of 29 December 2026; `docs/design-phone.md`, section 9.3): the keys of remote access. The desktop app stores its own device key and the key that checks `remote.json`. The phone app stores its own device key. They are only in the key store of the OS (the macOS Keychain, the Windows Credential Manager, the Secret Service on Linux, the Android Keystore, the iOS Keychain). The app never logs, shows or exports them and never gives them to a child process. The exception covers only these keys of the app itself: never a login or a credential of a CLI, an API key, or a token of a member (the bus token included). The app never stores any of those. A debug build and the tests never use the key store of the OS (`docs/design-phone.md`, section 9.4).
- Only `update/source.rs` sends a request of the updater: it is the only file of `src-tauri/src/` that names the crate `tauri_plugin_updater`, and the only one that names `reqwest` outside test code (`tests/architecture.rs` checks both), and only the update service calls it. The webview gets no permission of the plugin, no command takes a URL, a path or a version to install from the UI, and no bus tool reaches the updater. With the switch "Check for updates" off, or in a build with no `plugins.updater`, the app sends no update request. The app installs only a package with a signature of the owner's key for a newer version, and never weakens a setting of the plugin (`docs/design-updater.md`, sections 3, 4 and 5).
- No agent reads, lists, copies, hashes or searches the folders of the owner's key files, `~/aichatrooms-keys` (the update signing key) and `~/aichatrooms-cert` (the certificate key of D10), and no test or script of the repository reads them by itself. Only public values (`UPDATER_PUBKEY`, the fingerprint of a certificate) come from the owner or from GitHub (`docs/design-updater.md`, section 13).
- The app does not log the environment it passes to child processes. Message bodies and tool inputs are logged only at debug level.
- No module of `hub/`, `supervisor/`, `drivers/`, `bus_mcp/`, `store/`, `worktree/`, `catalog/`, `export/` and `template_file/` uses remote access (`crate::remote`, `crate::background`, `aichatrooms_remote`), so no bus tool and no agent path reaches it. `tests/architecture.rs` checks it (`docs/design-phone.md`, sections 4.2 and 9.6).
- The user turns remote access on, and allows a pairing, only at the computer, in a panel of the OS that the core opens itself; no command, bus tool, argument, variable or link answers it. At a start, the core turns remote access on only from a `remote.json` that passes the check of section 9.2. In remote access, a paired phone can only take rights away: remove itself or another phone, and turn remote access off (`docs/design-phone.md`, sections 8.2, 8.4 and 9.2).
- The webview of the phone has the strict content security policy of the desktop, no remote address, and no permission of a plugin (barcode, biometric, notification): only the phone Rust calls them, and only the phone Rust writes the text of the prompt of a risky action (`docs/design-phone.md`, sections 16.1 and 19.4).
- The phone never logs a message body, the arguments of a call, a secret or a QR text, at any level. The desktop never logs a secret or a QR text, at any level. No log, of the desktop or of the phone, has a full public key above debug level: it shows the short form, the first 8 characters (`docs/design-phone.md`, sections 10 and 19.4).
- A layout rule of the phone goes into a `<name>.phone.css` file and starts with `[data-form="phone"]`, never with a width (`docs/design-phone.md`, section 14.1; `src/phone/phoneCss.test.ts`).
- Agents run on the user's subscription login. The app never requires an API key. The core removes API-key environment variables from agent processes by default. An API key is used only when the user turned on "Use my API key" for that provider, and only when the provider has no subscription login. When the user turns it off, no new turn runs on the key (`docs/design-m4.md`, section 6.3, decision 1). A missing key is an error only when there is also no login. A login that the user must renew is a separate state with its own message (PRD 5, "Agent process environment", (e)).
- Never launch Claude with `--bare` (PRD 6.2).
- An agent reaches the bus MCP server and no other MCP server, on each preset. Claude Code: `--strict-mcp-config` on each start. Codex: disable each configured server by name and set `features.apps: false`, then check that only the bus started (PRD 12).
- A driver sends the full launch settings on each start and each resume: MCP configuration, bus tool allowance, protocol card, permission preset, model and effort. The session of a CLI does not store them (PRD 6.2).
- The bus URL holds the member token. It never goes in the arguments of a process or in a log (PRD 9, PRD 12).
- A driver never logs the CLI outputs in the "Never log" list of `docs/drivers.md` above debug level, and never posts the compaction summary of a CLI to a room (PRD 12).
- A driver judges a Claude turn by `terminal_reason`, then `is_error`, then `subtype`. It never uses the exit code alone (PRD 6.1).
- A stop of a turn also cancels each steered message that has not started (PRD 6.1).
- The app keeps each "Always allow" rule itself. The app never writes to the settings files of the user or of a CLI (PRD 4, F6, PRD 12).
- The user decides in the app, for each repository, if the CLIs load its settings files (issue #370; `docs/design-m4.md`, section 20). The default is "not trusted". The record of the app is the only rule: do not read the trust of a CLI to widen it, and do not write a trust to the files of a CLI. A driver gets the trust in the launch settings on each start and resume. For a repository that is not trusted, Claude Code starts with `--setting-sources user`, and Codex gets `untrusted` for the working directory and each folder above it, on each preset (also Full auto). Codex compares these folders as text: on Windows the driver sends each spelling that Codex looks up (`docs/windows.md`, "Codex and the trust of a folder").
- The user settings of Claude Code (`~/.claude/settings.json`) apply to the agents on each preset, with their allow and deny rules. The project files that a repository can commit (`.claude/settings.json`, `.claude/settings.local.json`) load only when the user trusts the repository. In `-p` mode Claude Code then uses their hooks, `env` and helpers, and the allow rules of an untracked `.claude/settings.local.json`; the allow rules of `.claude/settings.json` only when the user also accepted the trust dialog of Claude Code for the folder (the app never writes that). An allow rule that applies lets an agent on Ask or Edit in worktree act with no request (`docs/design-m3.md`, decision 10). The help of the preset select and the docs say: "Allow rules in your Claude settings also apply. A repository that you trust loads its hooks, `CLAUDE.md`, skills and output styles, and the allow rules of an untracked `.claude/settings.local.json`; the allow rules of its `.claude/settings.json` do not apply unless you also trusted the folder in Claude Code itself." (PRD 6.4).
- Never start a member in the plan mode of Claude Code. Plan mode refuses the bus tools (PRD 6.2).
- The default permission preset for a new agent is "Edit in worktree", but for the moderator (M5: always Ask, with each request denied, PRD 6.4). The user can change the default in the settings (PRD 6.4, PRD 11.8). The interim rule of M1 and M2 ("each agent runs on Full auto", PRD 13, M1; `docs/design-m2.md`, decision 1) ends with M3. M3 adds the approvals tray, and the hub writes the preset of the agent form (`docs/design-m3.md`, section 7.1). Agents of M1 and M2 rooms keep Full auto, and each room with such an agent gets one notice in the timeline (`docs/design-m3.md`, decision 8). Do not change their preset in a migration.
- The preset "Full auto" runs an agent with the safety checks of its CLI off. It must be available for each agent, and the UI must show it (PRD 6.4).
- Each new setting of a room or of a member goes into `NewRoom` (or a type in it), so that a room template and a template file can hold it, and the full example files in `site/public/templates/` (`full.json`, `full.toml`, `full.yaml`) and the reference page `site/reference/template-file.md` get a value and a line for it. `tests/template_file.rs` fails until they have them. The unit tests in `src-tauri/src/template_file/tests.rs` fail for a field that the file layer does not see (a field with `skip_serializing_if`, a map, a table type that is not in their list) and for a setting of a running agent (`AgentSettings`) that `NewAgent` does not have. A record of one user on one computer (the trust of a repository, an "Always allow" rule, "Use my API key", an adopted session, a session ID, a token) never goes into `NewRoom` (`docs/design-template-files.md`, sections 3 and 10).
- Database changes are migrations from day one. Do not edit or rename a migration after it is merged into `develop`. Add a new one ("Parallel work" above).

The rules of M5 (`docs/design-m5.md`):

- No delivery of a message of an agent to another agent exists without a gate decision: an allow or a redirect of the moderator, or an action of the human. The human is not gated (PRD 7.2).
- The hub decides each gate rule from stored rows. No gate rule needs the UI, the supervisor or a driver, and the supervisor does not know the gate.
- A gate decision, its decision notice to the sender and its deliveries are one transaction, with the decision notice first. Each redirect and each refusal has a decision notice, also one of the human with no reason. A message has at most one gate decision. Nobody changes the body of a message (PRD 7.3).
- The return of an undecided gate delivery and the change of its message to `needs_human` are one transaction, in `finish_inputs`, in `recover` and at the time limit. Do not write the re-flag or the escalation after the commit of the finish (`docs/design-m5.md`, section 4.3).
- Each room has exactly one moderator. The hub enforces it: a create needs one, and the moderator is replaced, never removed. Only a room of an earlier version has none, and it holds each agent-to-agent message for the human (PRD 4, F1 and F2).
- The moderator does no repository work: no worktree, an empty folder of the app that is never trusted, the preset Ask, and the supervisor denies each of its permission requests with no tray row, before the "Always allow" rules (PRD 6.4). The supervisor decides this by `is_moderator` only, never by `cwd` or `worktree_path`.
- No migration changes the row of a moderator of an earlier version. The hub replaces such a moderator at the first start of its room on M5, with the same provider, model, effort and prompt and a new session. The app never deletes its worktree (`docs/design-m5.md`, section 13.6).
- A session that was replaced decides nothing: the hub refuses its claims, its gate decisions and its messages by the stored `replace_count` of the member and of its open session, and the supervisor revokes its bus token before it stops it. A replace never resets an `in_turn` gate delivery: that row returns through the finish of the old turn. The manager stops the old actor with `end_session: false` and starts the new actor only after the old one ended; the start of the new actor ends the old session row (`docs/design-m5.md`, section 10.2).
- The roster of each agent holds the name, the role and the description of each other agent, as quoted strings. Only the roster of the moderator also holds the full prompt of each other agent, between fence lines with a random marker; an agent reads them with `members(prompts: true)` (owner decision of 2026-12-22, issue #428). Never cut a prompt or a description: the hub refuses an edit over the limit (PRD 8.3).
- The helper-agent tools of Codex are off for each member, on each preset. When a helper agent still starts, the driver stops the turn and the Codex process. This is a stop of the app (`DriverEvent::StoppedByApp`): it counts no attempt for a delivery and uses no automatic restart of another member (PRD 6.2, PRD 12).
- A message of the human is never a gate item, and no decision notice goes to the human (PRD 7.2).

## Process

- Build milestones in order. Do not start one until the previous one meets its "done when" test (PRD 13).
- M0 spikes are throwaway. Their job is to replace every *verify* in PRD 5 and 6.2 with a tested answer.
- Where `docs/drivers.md` says "not tested", write a live test before you depend on the behaviour.
- When a vendor protocol differs from PRD 6.2, follow the vendor's current documentation and record the difference in `docs/drivers.md`. Vendor protocols change often, so check the docs instead of relying on memory.
- Stop and ask the owner before building on an open question in PRD 2. The owner decided each decision of the updater on 2026-12-29 (`docs/design-updater.md`, section 15): build the updater issues as section 16 writes them. The owner decided each decision of the phone design on 2026-12-29 (`docs/design-phone.md`, section 23): build the phone issues as `docs/design-phone-issues.md` writes them. The proposals and the open points of `docs/design-m5.md` (sections 2.2 and 22) wait for the owner, except the points that section 22 marks as decided: build each one as written, and tell the owner before you change one. A PRD rule with the mark "(proposed)" is a recommendation: build it as written, and tell the owner before you change it.
- `docs/reference/vibe-code/` holds lessons from the owner's earlier app. Read it before you work on a driver, on process handling or on the Tauri shell. It is evidence, not a spec.
- If the PRD is wrong or incomplete, say so and propose the change. Do not silently diverge from it.

## Tests

- Hub and supervisor tests use a scripted `FakeDriver`. No unit test may need a real CLI.
- Every routing rule in PRD 7.2 and every guardrail in PRD 7.5 has a unit test.
- A property test covers interleaved sends, turn completions and simulated crashes: `seq` has no gaps, and every delivery ends `done` or `failed`.
- M5 (`docs/design-m5.md`, sections 19.1 and 19.2): the property test also covers gated sends, each decision, a moderator that cannot run, a replace of the moderator and a crash at each point. It proves that no delivery of a message of an agent to another agent exists without an allow, a redirect or an action of the human, that each message at the gate ends decided, that each redirect and each refusal has its decision notice, and that a session that was replaced changes nothing. `tests/hub_property.rs` has one model of the gate: issue 4.1 of M5 builds it for the M1 to M4 models, and issue 5.2 extends it. Do not add a second one. A `FakeProvider` moderator allows each message by default, so a test of another subject does not script the gate.
- The properties in `tests::property` of `supervisor/machine/mod.rs` (the supervisor state machine) run 10 000 cases each, about 1 s in CI. For a long local run, set `MACHINE_PROPERTY_CASES=<count>`, for example `MACHINE_PROPERTY_CASES=200000 pnpm --dir <worktree> test:rust --lib supervisor::machine::tests::property`. Do not lower the default in a commit: the rare interleavings come only at a high count.
- Tests against real CLIs run only when `AICHATROOMS_LIVE_TESTS=1`.
- No test and no run of an agent contacts a public relay, the lookup service of `iroh` or another computer. An endpoint in a test uses 127.0.0.1 only, with no relay and no lookup. The exceptions start their own relay server inside the test process, on 127.0.0.1: the spike `spikes/remote-filter/` and `src-tauri/tests/remote_relay_filter.rs`. Only the owner steps use a real network (`docs/design-phone-issues.md`, common rules).
- Driver parser tests replay recorded CLI output from `src-tauri/tests/fixtures/`. A missing fixture for a tested CLI version fails the test.

## Writing style

Write prose in ASD-STE100 Simplified Technical English. This applies to documentation, code comments, commit messages, PR descriptions and messages to the owner. Strict compliance is not required. Aim for about 80%:

- Use short sentences. One instruction or one idea per sentence.
- Use the active voice and the simple present tense where possible.
- Use one word for one meaning, and use the same word each time. The terms in "Vocabulary" above are the approved technical names.
- Prefer simple, common words. Do not use idioms or slang.
- Write instructions as commands ("Run the tests", not "The tests should be run").

Clarity and accuracy come first. Break an STE rule when the rule makes the text less clear.

## Git and worktrees

- `main` is the release branch. `develop` is the integration branch.
- Do all work in a git worktree in `.worktrees/`, on its own branch. Never work in the root project directory. Never commit directly to `develop` or `main`.
- Create the worktree from `develop`: `git worktree add .worktrees/<name> -b <branch> develop`. Then make every edit and run every command inside that worktree.
- `.worktrees/` is ignored by git. Do not commit anything from the root that points into it.
- Commit or push only when asked.
- A PR that completes an issue says `Closes #N` in its description. Repeat the keyword before every issue number (`Closes #1, closes #2`). GitHub closes only the first issue otherwise.

### Disk space

Each worktree has its own Rust build folder (`src-tauri/target/`, and `spikes/target/` for the spikes). One build folder can grow to more than 10 GB. With many worktrees, the disk becomes full and every build fails.

- After a PR merges, remove its worktree and its local branch: `git worktree remove .worktrees/<name>`, then `git branch -D <branch>`. Do not keep a worktree for later reference.
- Keep at most one worktree for each running agent. Before you make a new worktree, remove your old one.
- Do not set `CARGO_TARGET_DIR` to a folder outside your worktree, and do not share a build folder between worktrees. Cargo locks its build folder, so parallel builds would wait for each other.
- Before you start several agents, check the free space (`df -h`). Below 60 GB, remove the worktrees that you no longer need. Below 20 GB, stop and ask the owner.
- If a build fails with "No space left on device", stop and report it. Do not delete files outside your own worktree to make space.
- The dev profile in `src-tauri/Cargo.toml` builds the dependencies with no debug info and keeps line tables for this crate. Do not turn full debug info back on in a commit.
