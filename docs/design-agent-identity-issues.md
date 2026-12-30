# Issue drafts: a private bus identity for each agent (#431)

These issues build `docs/design-agent-identity.md`. Each one is small and owns its files. Read the rules at the top of the design first.

Common rules for each issue:

- Read `AGENTS.md`, `docs/design-agent-identity.md` (the sections that the issue names), and `docs/design.md`, section 5.1.
- The code blocks of the design are the contract. Change a contract only together with the design, in the same PR.
- Edit only the files that the issue owns. List any other edited file at the top of the PR description.
- Platform code and `unsafe` only in `src-tauri/src/process/platform.rs` and `src-tauri/src/process/platform/`.
- No token, no URL with a token, no address or pid of another process in a log line. No test or live check tries to take an identity.
- The repository is public: describe a weakness by what is readable or usable by whom, never with steps.
- Each PR says `Part of #431`, except the last issue, which says `Closes #431`.

Order: issue 1 (the spike) first. Issues 2 and 3 can run in parallel with it. Issue 4 needs 2 and 3. Issue 5 needs 1 and 4. Issue 6 needs 1, 4 and 5.

## 1. Spike S1: the bus connection of each CLI (live, no turn)

- **Goal.** Replace each "not tested" of the design that R1, R2 and R3 depend on with a tested answer: the owner of the bus connection of each CLI, a read of the Claude launch file after the start, the bus URL in the folders of each CLI, and the proxy behaviour.
- **Read first.** Design sections 3.2, 7.3, 8.1, 8.2, 11.2 and 14. `docs/drivers.md`, "Bus attach, MCP isolation and protocol card (#4)" and "No login" of each CLI. `src-tauri/tests/live_codex_trust.rs` (a live test with no turn and no login).
- **Build.** `src-tauri/tests/live_identity.rs` (new). Without `AICHATROOMS_LIVE_TESTS=1` it prints "skipped" and starts no process. It starts the real `claude` and `codex app-server` through `process/` with a new, empty `CLAUDE_CONFIG_DIR` or `CODEX_HOME` for each case, and a real `BusServer`. It spends no turn and uses no login. The check of the owner uses a test copy of the platform lookup of issue 2 when that is merged, else a test helper in the test file that reads the OS table (Linux and macOS through `lsof` with no admin right is acceptable for a spike, Windows through `Get-NetTCPConnection`; the helper prints only "same process" or "other process"). Cases:
  1. The owner of each bus connection is the CLI process (Claude Code) and the app-server (Codex).
  2. Claude: remove `mcp.json` after `mcp_status` shows `connected`, then make the CLI connect again (the control request `mcp_reconnect` when the CLI has it, else a bus that refuses one request). Record if it connects with no file. If no reconnect is possible with no turn, record that.
  3. After each case, search the throwaway folder of the CLI for the token text. Record only "found" or "not found" and the kind of file.
  4. With `HTTP_PROXY` and `http_proxy` set to a local test listener and no `NO_PROXY`: record if the CLI sends the bus request to the listener. Then the same with `NO_PROXY=127.0.0.1,localhost`.
  The result goes to `docs/drivers.md`, a new section "The bus identity (#431)", with the CLI versions and the system. Add the command to `AGENTS.md`, "Live tests".
- **Owns.** `src-tauri/tests/live_identity.rs`, `docs/drivers.md` (the new section only), `AGENTS.md` (the live test paragraph only).
- **Depends on.** Nothing. The owner approves the run (design section 13, O2). The run is on macOS; Windows when the owner runs it at a Windows machine; no Linux run.
- **Acceptance.** The test compiles and is skipped in CI. The section in `docs/drivers.md` has an answer for each of the 4 cases on each system that ran, and "not verified" for each other system. No output holds a token.
- **Size S. Live: yes, 0 turns.**

## 2. The owner of a loopback connection, on each system

- **Goal.** `process::platform::holds_loopback_connection` on macOS, Linux and Windows, and `ChildControl::identity`.
- **Read first.** Design sections 7.3, 9.2 and 12. `src-tauri/src/process/platform.rs` (`ProcessIdentity`, `check`), `docs/windows.md`.
- **Build.** The function of design section 9.2 in `platform.rs`, with one form in `platform/unix.rs` (Linux: `/proc/net/tcp` and the `fd` links of the pid, no `unsafe`; macOS: the descriptor list and the socket info of the pid, with `libc` FFI or a crate that the issue checks for current versions and licence) and one in `platform/windows.rs` (`GetExtendedTcpTable`; add the `windows-sys` features `Win32_NetworkManagement_IpHelper` and `Win32_Networking_WinSock`). The function checks the identity first (`check` gives `Same`), and returns an error for each case that it cannot read. `ChildControl::identity` in `process/manager.rs`. A test helper of `test-support` that starts a child which opens a loopback connection and waits.
- **Owns.** `src-tauri/src/process/platform.rs`, `src-tauri/src/process/platform/unix.rs`, `src-tauri/src/process/platform/windows.rs`, `src-tauri/src/process/manager.rs` (`identity` only), `src-tauri/Cargo.toml` and `Cargo.lock` (the features or the crate only).
- **Depends on.** Nothing.
- **Acceptance.** The platform tests of design section 11.1 pass in CI on macOS, Linux and Windows: true for the own connection, false for a wrong port, a wrong remote address, a dead identity, a reused pid and a connection of a child. `unsafe` only in the platform files (`tests/architecture.rs` passes). The PR reports the time of one lookup on each CI system.
- **Size M. Live: no.** Code only for one system goes through CI of that system: say so in the report.

## 3. The bind slot in `BusUrl`

- **Goal.** `BusUrl` carries a `BusPeer` slot that the driver binds and the bus reads.
- **Read first.** Design sections 7.2 and 9.1. `src-tauri/src/drivers/mod.rs` (`BusUrl`, `LaunchConfig`), `src-tauri/src/bus_mcp/tokens.rs` (`issue`).
- **Build.** `BusUrl` and `BusPeer` of design section 9.1. `PartialEq` of `BusUrl` compares the URL only, so `LaunchConfig` keeps its derives. `BusPeer::bind` takes one identity; a second bind with another identity is an error, the same identity again is `Ok`. `wait_bound` uses tokio time. `bind_own_process` only with `cfg(test)` or `test-support`. `TokenTable::issue` makes the slot, keeps an `Arc` of it in the entry, and returns it in the `BusUrl`; `lookup` returns the slot with the `MemberRef`. The bus does not check the slot yet (issue 4).
- **Owns.** `src-tauri/src/drivers/mod.rs` (`BusUrl`, `BusPeer` only), `src-tauri/src/bus_mcp/tokens.rs`.
- **Depends on.** Nothing (it uses `ProcessIdentity`, which exists).
- **Acceptance.** Unit tests: one bind; a second bind with another identity is refused and the first holds; `wait_bound` returns at the bind and `None` at the limit; a revoke drops the slot; a new `issue` gives a new, empty slot. No behaviour of the bus changes: each existing test passes.
- **Size S. Live: no.**

## 4. The peer check in the bus, and the binds of the drivers

- **Goal.** R1: the bus serves a request with a valid token only from the bound process, and each driver binds its process.
- **Read first.** Design sections 7 and 9.3 to 9.5. `src-tauri/src/bus_mcp/server.rs` (the module documentation, `handle`, the connection task), `docs/design.md`, section 5.1.
- **Build.**
  - `bus_mcp/server.rs`: `PeerLookup`, the OS lookup (through `holds_loopback_connection`), `BIND_WAIT`, `LOOKUP_LIMIT`, `PeerRefusal`, `start_with_lookup`, and the steps 2 to 4 of design section 7.1 in `handle`, after the token check and before the other checks. The lookup runs in `spawn_blocking` with `LOOKUP_LIMIT`. The cache for each pair of connection and member lives in the connection task. One warning for each token at the first refusal.
  - `BusEvent::PeerRefused` to the supervisor manager, and one member warning for each token (design section 7.5). The issue chooses the channel in `state.rs`; the hub is not involved.
  - `drivers/claude/driver.rs`: bind in `Session::spawn` before the first `await`.
  - `drivers/codex/`: keep the app-server identity; bind before the write of `thread/start` and `thread/resume`.
  - `drivers/fake.rs`: `bind_own_process` at `start` and `resume`.
  - The tests that call the bus over HTTP with a token from `issue` (`tests/common`, `tests/live_common/moderator.rs` and the others that `grep` finds) bind the test process.
  - Update `docs/design.md`, section 5.1 and 5.4, with the rules of design section 9.5.
- **Owns.** `src-tauri/src/bus_mcp/server.rs`, `src-tauri/src/bus_mcp/mod.rs`, `src-tauri/src/state.rs` (the event channel only), `src-tauri/src/supervisor/manager.rs` (the member warning only), `src-tauri/src/drivers/claude/driver.rs` (the bind only), `src-tauri/src/drivers/codex/server.rs` and `driver.rs` (the bind only), `src-tauri/src/drivers/fake.rs` (the bind only), the test helpers that bind, `src-tauri/tests/architecture.rs` (the rule for `BusPeer::bind`), `docs/design.md` (sections 5.1 and 5.4 only).
- **Depends on.** 2, 3.
- **Acceptance.** The bus, driver, architecture and scenario tests of design section 11.1 pass. An unknown token still gets `404` with no wait and no lookup. The property test of the bus connections passes. `pnpm check` passes. The PR says that the live start path waits for issue 1 (S1) before a release.
- **Size M. Live: no.**

## 5. R2 and R3: the launch file and the proxy variables

- **Goal.** Remove the Claude launch file after the start check (only when S1 showed that the CLI does not read it again), and add loopback to `NO_PROXY` and `no_proxy` of each CLI.
- **Read first.** Design sections 8, 9.4 and 13 (O3, O4). The result of issue 1 in `docs/drivers.md`.
- **Build.** In the Claude driver, remove `mcp.json` when the start check sees the bus `connected` and alone; the folder stays until the exit, and a failed start removes it as today. If S1 showed a read of the file after the start, do not build this part and say so in the PR. `drivers/mod.rs`: `loopback_no_proxy`, used by both drivers in `extra_env`. Update the "Never log" row in `docs/drivers.md`.
- **Owns.** `src-tauri/src/drivers/claude/driver.rs` and `launch.rs` (the remove and `extra_env` only), `src-tauri/src/drivers/codex/factory.rs` or the file that builds the app-server `ChildSpec` (`extra_env` only), `src-tauri/src/drivers/mod.rs` (`loopback_no_proxy` only), `docs/drivers.md` (the "Never log" row only).
- **Depends on.** 1 (for R2), 4.
- **Acceptance.** Driver tests: `mcp.json` is gone after `SessionReady`, the folder is gone after the exit, a failed start leaves nothing; `extra_env` holds both variables with the value of the user and the two names one time. `pnpm check` passes.
- **Size S. Live: no.**

## 6. The text: PRD, README or documentation site, windows.md

- **Goal.** The documents say what is true after R1 to R3, and what stays not possible.
- **Read first.** Design sections 6.3, 10 and 12.
- **Build.** Apply the proposed text of design section 10 to PRD 9 and PRD 12 (with the R2 sentence only if issue 5 built R2), to the README "Known limits" or, after PR #539, to the page "Known limits and troubleshooting" of `site/`, and the lines of design section 12 to `docs/windows.md` ("Not verified on Windows") and `docs/design-m4.md`, section 11.5 ("Not verified on Linux"). Update the state of #431 in `AGENTS.md` and in the row v0.2.0 of PRD 13.
- **Owns.** The PRD (sections 9, 12 and 13 only), `README.md` or the page in `site/`, `docs/windows.md` (one line), `docs/design-m4.md` (one line in 11.5), `AGENTS.md` (the state only).
- **Depends on.** 1, 4, 5.
- **Acceptance.** Each sentence matches the code and the result of S1. No sentence promises what design section 6.3 or 14 lists as not possible or not verified. No text gives steps that take an identity. The PR says `Closes #431`.
- **Size S. Live: no.**
