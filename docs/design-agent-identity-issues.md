# Issue drafts: a private bus identity for each agent (#431)

These issues build `docs/design-agent-identity.md`. Each one is small and owns its files. Read the rules at the top of the design first.

**The decisions are made.** The owner answered O1 to O9 on 30 December 2026, each one as recommended (design section 13). For v0.2.0: R1 on macOS only (O9 no), with the learn step for a launcher (O3), no switch (O6), R3 (O7), and L1 and L2 as a release condition (O4). R2 (issue 7) comes after v0.2.0 (O8). Each issue waits for the answers that it needs (the table in design section 13); an open or a changed answer does not take its recommendation by silence.

Common rules for each issue:

- Read `AGENTS.md`, `docs/design-agent-identity.md` (the sections that the issue names), and `docs/design.md`, section 5.1.
- The code blocks of the design are the contract. Change a contract only together with the design, in the same PR.
- Edit only the files that the issue owns. List any other edited file at the top of the PR description.
- Platform code and `unsafe` only in `src-tauri/src/process/platform.rs` and `src-tauri/src/process/platform/`.
- No token, no URL with a token, no address or pid of another process in a log line. No test or live check tries to take an identity.
- The repository is public: describe a weakness by what is readable or usable by whom, never with steps.
- No setting, switch or variable turns the peer check off (design D4, owner decision O6).
- Each PR says `Part of #431`, except issue 6, which says `Closes #431` when the release condition passed.
- No `PeerRefused` changes the state of a member, also of the moderator (design section 7.5).
- The owner answered O9 with no: in v0.2.0, R1 is on only on macOS (`platform::PEER_CHECK_ON`, a rule of the build, never a setting). Windows and Linux keep the behaviour of v0.1.0 for the bus. R3 applies on each system.

## Order and scope

| Wave | Issue | v0.2.0 | Gate |
| --- | --- | --- | --- |
| 0 | 1. Spike S1 and S1-T (macOS) | Yes | O2 yes. Its result can stop the build before any product code |
| 1 | 2. The owner of a loopback connection (macOS) | Yes | S1 (macOS) passed |
| 1 | 3. The bind slot and `PeerProcess` | Yes | S1 (macOS) passed |
| 2 | 4. The peer check in the bus, the binds of the drivers, R3 | Yes | 2, 3 |
| 3 | 5. The text | Yes | 4 |
| 3 | 6. The live checks of the release (L1, L2) | Yes: a release condition (O4) | 4; owner approval of the runs |
| 3 | 8. The member warning, classes "in the tree" and "unknown" | Yes | 4 |
| Later | 7. R2: remove the Claude launch file after the start | After v0.2.0 (O8) | 6 (L1 step 4) |
| Later | 8b. The member warning, class "other" | Can wait | 8 |
| Later | 9. R1 on Windows and Linux: the lookup forms, then the check on | After v0.2.0 (O9 no) | 4 |
| Later | 1b. Spike S1 (Windows and npm part) | After v0.2.0 (O9 no) | 9 (its first step); the owner at a Windows machine |

If S1 or S1-T shows two owners for one CLI process, or an owner that is neither the leader nor a direct child of it, stop: no issue of wave 1 starts until the owner decides (design section 11.2, "What S1 can stop").

## 1. Spike S1: the bus connection of each CLI (live, no turn)

- **Goal.** Replace each "not tested" of the design that R1 and R3 depend on with a tested answer, before any product code: the start path with no turn (S1), and the turn cases in record mode (S1-T).
- **Read first.** Design sections 3.2, 7.2, 7.3, 8.2, 11.2 and 14. `docs/drivers.md`, "Bus attach, MCP isolation and protocol card (#4)", the `mcpServer/tool/call` lines of the Codex bus section, and "No login" of each CLI. `src-tauri/tests/live_codex_trust.rs` (a live test with no turn and no login).
- **Build.** `src-tauri/tests/live_identity.rs` (new). Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped" and starts no process. It starts the real `claude` and `codex app-server` through `process/` with a new, empty home folder, cache folder (`XDG_CACHE_HOME` on Linux; on macOS the home folder moves the cache folder), `CLAUDE_CONFIG_DIR` and `CODEX_HOME` for each case, and a real `BusServer` that records the owner of each connection and refuses nothing. The first group spends no turn and uses no login: the cases of design section 11.2, S1, cases 1 to 5 and 7 (case 6 when the owner gives an npm install). The second group, S1-T, uses the real login and spends about 3 real turns and 1 compaction step (cap 4 turns): the three turn cases of design section 11.2. The owner check uses `lsof` with no admin right on macOS (issue 2 waits for this result); the result holds only "leader", "child", "grandchild" or "other". The pass criterion is design section 11.2, "Pass criterion of S1": one and the same owner for each connection of one CLI process. The result goes to `docs/drivers.md`, a new section "The bus identity (#431)", with the CLI versions and the system. Add the command to `AGENTS.md`, "Live tests".
- **Owns.** `src-tauri/tests/live_identity.rs`, `docs/drivers.md` (the new section only), `AGENTS.md` (the live test paragraph only).
- **Depends on.** Nothing. The owner approved the run (O2 yes, 30 December 2026).
- **Acceptance.** The test compiles and is skipped in CI. The section in `docs/drivers.md` has an answer for each case on macOS, and "not verified" for Windows and Linux. No output holds a token. The PR says in its first line if R1 as designed can ship for each CLI (the pass criterion), and gives the number for `MAX_PEER_PENDING` (case 7).
- **Size S. Live: yes, 0 turns (S1) and about 3 turns and 1 compaction step (S1-T).**

## 1b. Spike S1 on Windows, and with an npm install (after v0.2.0)

- **Goal.** Cases 1, 2, 4, 5 and 6 of S1 on Windows, with a native and an npm install of each CLI where the owner has one. Not in v0.2.0: R1 is not on Windows there (O9 no). This run is the input for the second step of issue 9.
- **Read first.** Issue 1, design section 12, `docs/windows.md`.
- **Build.** The same test file, with the Windows form of the lookup from the first step of issue 9 (no PowerShell, no `lsof`). The pass criterion of design section 11.2 applies. The owner runs it at a Windows machine. The result goes to the section of issue 1 and to `docs/windows.md`, "Not verified on Windows" (the line is removed or kept by the result).
- **Owns.** `src-tauri/tests/live_identity.rs` (the Windows part only), `docs/drivers.md` (the same section), `docs/windows.md` (one line).
- **Depends on.** 1, and the first step of issue 9. The owner at a Windows machine.
- **Acceptance.** An answer for each case on Windows, or "not run" with the reason. No output holds a token.
- **Size S. Live: yes, 0 turns.**

## 2. The owner of a loopback connection (macOS)

- **Goal.** `process::platform::loopback_connection_owner` on macOS, `platform::PEER_CHECK_ON`, and `ChildControl::identity`. The Windows and Linux forms come after v0.2.0 (issue 9; O9 no).
- **Read first.** Design sections 7.3, 7.6, 9.2 and 12. `src-tauri/src/process/platform.rs` (`ProcessIdentity`, `check`, `is_child_of`, `all_processes`), `docs/windows.md`.
- **Build.** The function and the constant of design section 9.2 in `platform.rs`. In `platform/unix.rs` the macOS form: the descriptor list and the socket info of each candidate, with `libc` FFI, or a crate after a check of its current version and licence; each candidate is checked with `check` before and after the read; an error for each case that it cannot read. On Linux (`platform/unix.rs`) and on Windows (`platform/windows.rs`), the function returns `ErrorKind::Unsupported` and `PEER_CHECK_ON` is false (each system file gives the same public items). `ChildControl::identity` in `process/manager.rs`. A test helper of `test-support` that starts a child which opens a loopback connection and waits.
- **Owns.** `src-tauri/src/process/platform.rs`, `src-tauri/src/process/platform/unix.rs`, `src-tauri/src/process/platform/windows.rs` (the `Unsupported` form and the constant only), `src-tauri/src/process/manager.rs` (`identity` only), `src-tauri/Cargo.toml` and `Cargo.lock` (a crate only, if one is used).
- **Depends on.** S1 (macOS) passed (O1 yes).
- **Acceptance.** The platform tests of design section 11.1 pass in CI on macOS; on Linux CI the function returns `Unsupported` and `PEER_CHECK_ON` is false. `unsafe` only in the platform files (`tests/architecture.rs` passes). The PR reports the time of one lookup on macOS.
- **Size M. Live: no.** Code only for one system goes through CI of that system: say so in the report.

## 3. The bind slot and `PeerProcess`

- **Goal.** `BusUrl` carries a `BusPeer` slot; a `PeerProcess` records one started CLI process with its learn step and its seal.
- **Read first.** Design sections 7.2 and 9.1. `src-tauri/src/drivers/mod.rs` (`BusUrl`, `LaunchConfig`), `src-tauri/src/bus_mcp/tokens.rs` (`issue`, `resolve`).
- **Build.** `BusUrl`, `BusPeer` (with `mark_refused` and `refused`) and `PeerProcess` of design section 9.1. `PartialEq` and `Eq` of `BusUrl` compare the URL only, so `LaunchConfig` keeps its derives. `BusPeer::bind` takes a second `PeerProcess` only when the leader of the first one is gone (`platform::check` is not `Same`). `wait_bound` uses tokio time. `PeerProcess::own_process` only with `cfg(test)` or `test-support`. `TokenTable::issue` makes the slot, keeps an `Arc` of it in the entry, and returns it in the `BusUrl`; `resolve` returns the slot with the `MemberRef`. The bus does not check the slot yet (issue 4).
- **Owns.** `src-tauri/src/drivers/mod.rs` (`BusUrl`, `BusPeer`, `PeerProcess` only), `src-tauri/src/bus_mcp/tokens.rs`.
- **Depends on.** S1 (macOS) passed (O1 and O3 yes).
- **Acceptance.** Unit tests: one bind; a second bind while the first leader is alive is refused and the first holds; a second bind after the first leader is gone is accepted, also when its pid now belongs to another process (`Reused`: the same pid with another start time); the learn step takes one identity and the seal ends it; two learns of different owners at the same time from two threads: exactly one passes, and a learn after the seal sets nothing (the learned identity and the seal are one state behind one lock); `wait_bound` returns at the bind and `None` at the limit; a revoke drops the slot; a new `issue` gives a new, empty slot; `refused` is true after `mark_refused` and false after the next bind. No behaviour of the bus changes: each existing test passes.
- **Size S. Live: no.**

## 4. The peer check in the bus, the binds of the drivers, and R3

- **Goal.** R1: the bus serves a request with a valid token only from the bound process, and each driver binds its process. R3 in the same PR, because R1 without R3 refuses each agent of a user with a local proxy.
- **Read first.** Design sections 7, 8.2 and 9.3 to 9.5. `src-tauri/src/bus_mcp/server.rs` (the module documentation, `handle`, the connection task), `docs/design.md`, section 5.1.
- **Build.**
  - `bus_mcp/server.rs`: `PeerLookup`, the OS lookup (used by `start` only when `platform::PEER_CHECK_ON`; `start_with_lookup` checks on each system), `BIND_WAIT`, `LOOKUP_LIMIT`, `MAX_PEER_PENDING` (above the number of S1 case 7), `PeerRefusal`, `RefusedOwner`, `start_with_lookup`, and the steps 2 to 5 of design section 7.1 in `handle`, right after the token check and before `Host`, `Origin`, the method and the member slot. A request over `MAX_PEER_PENDING` waits for a place, within `BIND_WAIT`. The lookup runs in `spawn_blocking` with `LOOKUP_LIMIT`. The cache key is the pair (connection, bound identity). One warning for each token at the first refusal. The class of the owner (`InTree`, `Unknown`, `Other`), and `BusPeer::mark_refused` for `InTree` and `Unknown` (design section 7.5).
  - `BusEvent::PeerRefused` to the supervisor manager through one bounded channel that `state.rs` makes; the bus uses `try_send` only. The supervisor writes one log line for it and changes no member state (the member warning is issue 8). The member error of a refused CLI comes only from a check of the driver (design section 7.5): when a check reports the bus as lost and `BusPeer::refused` is true, the error holds the cause and the next step (for a start check, in the `message` of `StartCheck::BusConnection`; for Claude also at the check of a `system/init`). The hub is not involved.
  - `drivers/claude/driver.rs`: a `PeerProcess` and the bind in `Session::spawn` before the first `await`; the seal after the `mcp_status` check. The #490 retry makes a new `PeerProcess`.
  - `drivers/codex/`: one `PeerProcess` for each app-server; the bind before the write of `thread/start` and `thread/resume`; the seal at the first start check that passes on that process (a failed one does not seal).
  - `drivers/fake.rs`: `PeerProcess::own_process` at `start` and `resume`, with the same `cfg`.
  - R3: `loopback_no_proxy` in `drivers/mod.rs`, used by both drivers in `extra_env` (design section 8.2); for Claude Code in `drivers/claude/launch.rs`, where the agent launch builds `extra_env`.
  - The tests that call the bus over HTTP with a token from `issue` (`tests/common`, `tests/live_common/moderator.rs` and the others that `grep` finds) bind the test process.
  - `tests/m5_scenario.rs`: the case of design section 11.1, "Scenario", with `start_with_lookup`.
  - Update `docs/design.md`, sections 5.1 and 5.4, with the rules of design section 9.5.
- **Owns.** `src-tauri/src/bus_mcp/server.rs`, `src-tauri/src/bus_mcp/mod.rs`, `src-tauri/src/state.rs` (the event channel only), `src-tauri/src/supervisor/manager.rs` (the log line of `PeerRefused` only), `src-tauri/src/drivers/claude/driver.rs` (the bind, the seal and the cause text of a bus error only), `src-tauri/src/drivers/claude/launch.rs` (`extra_env` only), `src-tauri/src/drivers/codex/server.rs`, `driver.rs` and `factory.rs` (the bind, the seal, the cause text of a bus error and `extra_env` only), `src-tauri/src/drivers/fake.rs` (the bind only), `src-tauri/src/drivers/mod.rs` (`loopback_no_proxy` only), the test helpers that bind, `src-tauri/tests/m5_scenario.rs` (the new case), `src-tauri/tests/architecture.rs` (the rule for `BusPeer::bind`), `docs/design.md` (sections 5.1 and 5.4 only).
- **Depends on.** 2, 3.
- **Acceptance.** The bus, driver (also the #490 retry with a fake CLI that refuses `--thinking-display`, and the cause text with and without the mark), architecture, R3 and scenario tests of design section 11.1 pass. On Linux CI, `BusServer::start` runs no peer check, and each existing test passes. A supervisor test: a `PeerRefused` for the moderator and for an agent changes no member state. The scenario case fails when the check is removed (the PR shows one such mutation run). An unknown token still gets `404` with no wait and no lookup. A refused request takes no member slot. The property test of the bus connections passes. `pnpm check` passes. The PR says that the release waits for issue 6.
- **Size M. Live: no.**

## 5. The text: PRD, README or documentation site, windows.md

- **Goal.** The documents say what is true after R1 and R3, and what stays not possible, with no claim wider than design section 6.3.
- **Read first.** Design sections 6.3, 10 and 12. Owner decisions O5 and O9 (30 December 2026).
- **Build.** Apply the text of design section 10, as the owner approved it (O5 yes, with the variant for O9 no: R1 on macOS only, and the v0.1.0 limit for Windows and Linux), to PRD 9 and PRD 12, to the README "Known limits" or, after PR #539, to the page "Known limits and troubleshooting" of `site/` (also the line with the member error and its next step), and the lines of design section 12 to `docs/windows.md` ("Not verified on Windows") and `docs/design-m4.md`, section 11.5 ("Not verified on Linux"). Update the state of #431 in `AGENTS.md` and in the row v0.2.0 of PRD 13.
- **Owns.** The PRD (sections 9, 12 and 13 only), `README.md` or the page in `site/`, `docs/windows.md` (two lines), `docs/design-m4.md` (one line in 11.5), `AGENTS.md` (the state only).
- **Depends on.** 4, and the result of S1.
- **Acceptance.** Each sentence matches the code and the result of S1. No sentence promises what design section 6.3 or 14 lists as not possible or not verified. No text gives steps that take an identity.
- **Size S. Live: no.**

## 6. The live checks of the release: L1 and L2 (owner step)

- **Goal.** Show with real turns that each bus call of each CLI passes the check: a tool call in a turn, a call from a Claude subagent, a call after a compaction, and the full room of `live_m5`. A condition of the v0.2.0 release (O4).
- **Read first.** Design section 11.2 (L1, L2, release condition). `AGENTS.md`, "Live tests" (`live_m5`).
- **Build.** L1 as a new group of `live_identity.rs` (7 turn rows and 1 compaction step, cap 8; the moderator turns count in the cap; each new session has a first turn with no bus call, so the plan is more than the first estimate of about 4 turns): the four steps of design section 11.2. The bus runs with the real check, and the test records each refusal and the owner of each connection. L2 needs no code: one run of the default groups of `live_m5` on the build with issue 4. The results go to `docs/drivers.md`, the section of issue 1.
- **Owner step.** Approve and run, on macOS, before the release PR of v0.2.0 into `main`:
  1. L1: 7 turn rows and 1 compaction step (cap 8).
  2. L2: the default groups of `live_m5`, 14 planned real turns (cap 16).
  No Windows or Linux step for R1 in v0.2.0 (O9 no).
- **Owns.** `src-tauri/tests/live_identity.rs` (the group L1 only), `docs/drivers.md` (the same section), `AGENTS.md` (the command of L1 only).
- **Depends on.** 4. The owner approves the runs (O4 yes makes them a release condition).
- **Acceptance.** L1 and L2 pass with no `PeerRefused`, and the result names the owner of each connection. If a check refuses a real CLI after issue 4 merged, the release holds R1: revert issue 4 on `develop` before the release PR (there is no switch, O6), and the owner decides the next step. The PR says `Closes #431` when issues 1 to 5 and 8 are merged and this result is in. Issues 7, 8b, 9 and 1b come after v0.2.0 under their own issues.
- **Size S. Live: yes, L1 7 turn rows and 1 compaction step (cap 8) and L2 14 planned real turns (cap 16): 21 planned, cap 8 + 16. The meter of L1 stops the run when it sees a row over the cap, so L1 can pass its cap by one turn row (`docs/drivers.md`, "L1: the real bus with the check on (#565)").**

## 7. R2: remove the Claude launch file after the start check (after v0.2.0)

- **Goal.** The token is at rest in the launch file only during the start check (design section 8.1).
- **Read first.** Design section 8.1 and owner decision O8 (yes, 30 December 2026: not in v0.2.0). The results of S1 case 3 and L1 step 4.
- **Build.** In the Claude driver, remove `mcp.json` when the start check sees the bus `connected` and alone; the folder stays until the exit. A failed remove logs a warning and does not fail the start. A failed start removes the folder as today. Update the "Never log" row in `docs/drivers.md` and `docs/design.md`, section 5.4.
- **Owns.** `src-tauri/src/drivers/claude/driver.rs` (the remove only), `docs/drivers.md` (the "Never log" row only), `docs/design.md` (section 5.4 only).
- **Depends on.** 6, and S1 case 3 and L1 step 4 show no read of the file after the start.
- **Acceptance.** Driver tests: `mcp.json` is gone after `SessionReady`, the folder is gone after the exit, a failed remove does not fail the start, a failed start leaves nothing. `pnpm check` passes.
- **Size S. Live: no.**

## 8. The member warning for the classes "in the tree" and "unknown"

- **Goal.** After the seal, a refused process of the CLI or a refused new connection of the CLI itself shows on the member, with a next step (design section 7.5). In v0.2.0. A warning never changes the state of the member.
- **Read first.** Design sections 7.1 ("What a copied token can do"), 7.5 and 9.3.
- **Build.** The supervisor shows `Effect::MemberWarning` at the first `PeerRefused` after the seal for each token with the class `InTree` or `Unknown`, with the text of that class from design section 7.5. The warning reaches the member through the actor of that member. A `PeerRefused` of the class `Other` gives only the log line of issue 4. The bus sends at most one `PeerRefused` for each token, bound record, phase and class (design section 7.5), so after the seal the supervisor can get one of each class; it shows the warning for the first `InTree` or `Unknown` only. An `Other` event that comes first does not take its place.
- **Owns.** `src-tauri/src/supervisor/manager.rs` and `src-tauri/src/supervisor/actor/mod.rs` (the warning only), and their tests.
- **Depends on.** 4.
- **Acceptance.** One warning for each token, with the text of its class; none for a refusal before the seal (the start check of the driver reports that one); none for `Other`. No warning changes the state of the member, also of the moderator. `pnpm check` passes.
- **Size S. Live: no.**

## 8b. The member warning for the class "other" (can wait)

- **Goal.** The user sees one warning on the member when the bus refuses a copy of its token in another process (design section 7.5).
- **Read first.** Design section 7.5, issue 8.
- **Build.** The supervisor of issue 8 also shows the warning of the class `Other`, at most one for each token (one warning for each token over all classes).
- **Owns.** The same files as issue 8 (the class `Other` only).
- **Depends on.** 8.
- **Acceptance.** As issue 8, for the class `Other`. A copy that the bus refuses again and again gives one warning only.
- **Size S. Live: no.**

## 9. R1 on Windows and Linux (after v0.2.0)

- **Goal.** The peer check on Windows and Linux in a later release (O9 no for v0.2.0), and two limits of design section 7.3 with a tested answer or a clear text.
- **Read first.** Design sections 7.3, 12 and 14, `docs/windows.md`.
- **Build.** Two steps, each one PR:
  1. The Windows form (`GetExtendedTcpTable`, with a handle of each candidate held during the read; the `windows-sys` features `Win32_NetworkManagement_IpHelper` and `Win32_Networking_WinSock`) and the Linux form (`/proc/net/tcp` and the `fd` links of each candidate, no `unsafe`) of `loopback_connection_owner`, with the platform tests of design section 11.1. `PEER_CHECK_ON` stays false there. Issue 1b runs on this step.
  2. After issue 1b passed on Windows, and a run of each CLI on Linux: `PEER_CHECK_ON` true on that system, the text of design section 10 without the v0.1.0 sentence for that system, and the check at the Windows install of that release (design section 11.2). Before that, two points: Linux: check if each CLI version that the app supports is a process that the same user can inspect (dumpable); if a CLI is not, the member error names the cause. Both systems: `platform::children_of` reads the whole process table at each call there, so the walk of the tree of a member in `tree_owner` of `bus_mcp/server.rs` (design section 7.5) must use one read and `platform::descendants_in`. Windows: record the security products that send loopback connections through their own process, as the owner finds them, in `docs/windows.md`, and check that the member error of design section 7.5 tells the user what to do.
- **Owns.** `src-tauri/src/process/platform/unix.rs` (the Linux form), `src-tauri/src/process/platform/windows.rs`, `src-tauri/Cargo.toml` and `Cargo.lock` (the features only), `docs/windows.md`, `docs/design-m4.md` (section 11.5), the text of issue 5 for that system.
- **Depends on.** 4; step 2 also on issue 1b and the owner decision for that release.
- **Acceptance.** Step 1: the platform tests pass in CI of each system, and no behaviour changes. Step 2: each point has a result or "not verified" with the reason, and the owner approves the turn-on for each system.
- **Size M. Live: issue 1b and a Linux run (0 turns).**
