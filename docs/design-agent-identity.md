# Engineering design: a private bus identity for each agent (#431)

This document fixes the contracts for issue #431: the bus identity of an agent (its member token) must be out of reach of the other agents, on each permission preset where that is possible. It adds to `docs/design.md` (section 5, the bus) and to the designs of M2 to M5 and of the agent view. They stay valid where this document does not change them. Section 9 names each contract that this document changes. The work is in the scope of release v0.2.0, before the phone app ships (PRD 13, row v0.2.0).

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (`docs/design-agent-identity-issues.md`).
- Each answer with the mark "(proposed)" is a recommendation of this design. The owner may change it. Build it as written, and tell the owner before you change it.
- The code facts were checked against `develop` at commit `e61c757`. A name that does not exist yet has the mark "new".
- Each statement about the present state has a source: **[code]** (read in the code at `e61c757`), **[drivers.md]** (a tested answer in `docs/drivers.md`), **[vendor]** (the current vendor documentation, read on 29 December 2026), or **[not tested]**.
- The repository is public. This document describes each weakness by what is readable or usable by whom. It gives no steps that take an identity.

## 1. Scope

| # | Requirement (issue #431) | Section |
| --- | --- | --- |
| I1 | A design that keeps the bus identity of each agent out of reach of the other agents, on each preset where that is possible | 5, 6, 7, 8 |
| I2 | A statement in the PRD and the README of what stays not possible | 6.3, 10 |
| I3 | Tests of the new rule | 11 |

Out of scope:

- The confidentiality of the data of the app (the database, the transcripts, the worktrees of other agents). An agent that can read the data directory can read the transcripts today (PRD 12). That is a separate limit. Section 6.3 names it so that nobody reads this design as a fix for it.
- Messages as untrusted input (prompt injection through the room). The gate and the card handle it (PRD 7.2, 12). A message changes no identity.
- Availability against a hostile local process (PRD 12, "Local only": not a goal).
- External members (deferred, PRD 6.5). Their token must outlive the core and has no process that the app started. Section 7.8 says what a later design must do for them.
- Remote access of the phone app (`docs/design-phone.md`). It is a separate server and never takes a member token. This design does not change it.

## 2. Decisions (proposed)

| # | Question | Answer | Reason |
| --- | --- | --- | --- |
| D1 | What makes a token private enough | A token is usable only by the process that the app started for that member: the Claude Code process of the member, or the `codex app-server` process that holds the thread of the member (section 7). A copy of the token in another process gives no access | Reading cannot be stopped on each preset (section 4). Use can be stopped on each preset, by a check that the core makes itself |
| D2 | How the bus knows the process of a connection | It asks the OS who owns the client end of the loopback TCP connection, and compares that with the process identity (pid and start time) that the driver bound to the token (section 7.3) | The CLIs connect to an HTTP URL on loopback. No CLI needs a change. The OS tables are readable by the user of the core on each system [vendor docs of each OS; not tested in this app] |
| D3 | What happens when the check cannot decide | The bus refuses the request (`404`, as for an unknown token). Fail closed | A check that lets a request through on an error is no check |
| D4 | The launch file of Claude Code | The driver removes the MCP configuration file as soon as the start check sees the bus `connected` (proposed; only after spike S1 shows that the CLI does not read the file again, section 8.1) | The token is then at rest in a file for less than about 1 s per start, not for the whole life of the process |
| D5 | Proxy variables of the user | Each CLI gets `127.0.0.1` and `localhost` in `NO_PROXY` and `no_proxy`, added to the value of the user (section 8.2) | A CLI that sends a loopback request through a proxy gives the URL to the proxy, and with D1 such an agent loses the bus |
| D6 | Token in a variable, a helper command, a pipe or a one-use exchange | Not in this design (section 5.1) | Each one keeps the token readable or adds a CLI dependency, and D1 makes them unnecessary |
| D7 | A separate OS account or a sandbox of the app for each agent | Not in v0.2.0 (section 5.4) | Each needs admin rights or a login of each CLI for each account, or limits that the CLIs do not give for each preset |
| D8 | What the user sees | A refused request with a valid token writes one warning in the log and one warning on the member (section 7.5) | The user must know that a program tried to use the identity of an agent |

## 3. The present state

### 3.1 How the identity is made and checked

- The token is 32 random bytes from the OS, written as 64 lowercase hex characters. The bus keeps only the SHA-256 hash, in memory (`bus_mcp/tokens.rs`, `TokenTable`). **[code]**
- The supervisor calls `BusEndpoints::issue` before each `start` and each `resume` of a driver, so each process start has a new token. A new token revokes the earlier one. A replace of the moderator revokes the token before the old process stops (`docs/design-m5.md`, section 10.2). **[code]**
- The URL is `http://127.0.0.1:<port>/mcp/<token>`. The bus accepts each request whose path has a live token, from each local process. It checks the `Host` header, refuses an `Origin` header and accepts only `POST` (`bus_mcp/server.rs`, `handle`). It does not check which process sent the request. **[code]**
- `rmcp` runs stateless: no MCP session exists. Each request carries the token in its path. **[code]**
- `BusUrl` (`drivers/mod.rs`) prints `<bus url>` in `Debug` and `Display`. Only the bus makes one. **[code]**

### 3.2 Where the identity exists

"Same account" means each process of the OS user of the app, also each command of each agent, when no sandbox stops it. Section 4 says which sandbox stops what.

| # | Place | What | macOS | Linux | Windows | Source |
| --- | --- | --- | --- | --- | --- | --- |
| P1 | Memory of the core | The token text exists for a short time in `issue`, then in the `BusUrl` of the `LaunchConfig` of the member while its driver runs. The table keeps only hashes | Same account with the right to read the memory of the core (section 4.3) | Same | Same | [code] |
| P2 | Claude: the launch file `<data dir>/scratch/<member id>/claude-<uuid>/mcp.json` | The full URL with the token, as JSON. Mode 0600 in a folder with mode 0700 (Windows: a private access control list). The file exists from before the start of the process until the process exits: for the whole life of the agent process | Same account | Same account | Same account | [code] (`drivers/claude/launch.rs`, `write_launch_files`; `driver.rs`, `remove_launch_dir`) |
| P3 | Claude: the arguments of the process | Only the path of P2, not the token | Each local user can see the path in the process list | Same | Same | [code] |
| P4 | Claude: the memory of the CLI process | The URL, after the CLI read P2 | Same account with the right to read process memory | Same | Same | [drivers.md] (the CLI reads the file at its start) |
| P5 | Claude: the stdout pipe to the core | The `mcp_status` reply holds the URL in `config.url`. Only the core holds the read end. The driver never logs it above debug level | Only the core | Only the core | Only the core | [drivers.md] ("Never log"), [code] |
| P6 | Codex: the stdin pipe of `codex app-server` | `config.mcp_servers.room.url` in each `thread/start` and `thread/resume`. Only the core holds the write end, only the app-server the read end | Only these two | Same | Same | [code] (`drivers/codex/protocol.rs`) |
| P7 | Codex: the memory of the app-server process | The URL of each Codex member of each room: one app-server process serves all Codex members | Same account with the right to read process memory | Same | Same | [code] (one process, PRD 2 D11) |
| P8 | Codex: the stdout pipe | Error texts about the bus server hold the URL. The driver removes the token before it logs or shows them | Only the core | Same | Same | [drivers.md], [code] (`redact_bus_url`) |
| P9 | Environment of each child | No token. Each agent child gets the child marker variable only from the app, and the driver variables (`ENABLE_TOOL_SEARCH`) | n/a | n/a | n/a | [code] |
| P10 | Loopback traffic | The URL path in each request | A process with the right to capture packets on loopback (an admin right on each system) | Same | Same | [not tested] (OS fact) |
| P11 | The log, the database, the export, the transcripts of the app | No live token: the drivers and the supervisor replace each live token (issue #361). PRD 12 lists the limits of the redaction (a token that an agent sends in a message) | n/a | n/a | n/a | [code], PRD 12 |
| P12 | Files that each CLI writes in its own folders (Claude Code: session files, MCP log caches; Codex: session files, logs, state database) | Unknown if a CLI writes the URL there. Claude Code hides the token in its own error text (`REDACTED`) [drivers.md]; that does not prove that no file holds the URL | Same account | Same account | Same account | [not tested] |
| P13 | A proxy of the user | When a CLI sends the loopback request through an HTTP proxy from `HTTP_PROXY` or `HTTPS_PROXY`, the proxy gets the URL. The drivers set no `NO_PROXY` | The proxy | Same | Same | [code] (no `NO_PROXY`), [not tested] (the behaviour of each CLI) |

### 3.3 Summary of the present state

- A Claude member: its token is in a file of the data directory for the whole life of its process (P2). Each process of the same account that can read that folder can read it.
- A Codex member: its token is in no file of the app. It is in two pipes that only the core and the app-server hold, and in the memory of the app-server.
- Each process that has a token can use it from each process: the bus does not check the process (section 3.1). PRD 12 says this ("The member token is not private between agents").

## 4. Threat model

### 4.1 What a token gives

The token of a member gives each bus tool of that member: `send` as that member, `read_log` of the room, `members` with the prompts. The token of the moderator also gives the gate decisions, `read_turns` (the transcripts of each agent of the room) and the control tools (`stop_turn`, `compact`, `restart`). So the token of the moderator is the most valuable one.

### 4.2 The attacker

An agent of the app that does what its model decides, for example after it read a hostile file or message. It runs as the OS user of the app. It has no admin right. It can act only through its tools: file tools, shell commands, network tools of its CLI, and the bus tools of its own member.

To act as another member, it needs two steps: (R) read the token, and (U) send an HTTP request with it to the bus from a process of its choice. Today both steps are enough. The design must stop one of them on each preset.

Not an attacker of this design: another OS user (the modes 0600 and 0700 and the private access lists keep the files out of reach; a process of another user with no token gets `404`), a program that the user installed and that already runs as the user, and the vendor services.

### 4.3 What each preset permits

R-out: read a file outside the working directory. W-out: write a file outside the working directory. Net: open a TCP connection to `127.0.0.1` from a command. Mem: read or change the memory of another process of the same account.

| CLI and preset | R-out | W-out | Net from a command | Mem |
| --- | --- | --- | --- | --- |
| Claude Code, Ask | A request for the file tools and for most read-only commands [vendor]. `ls` caused no request (#7) [drivers.md] | A request [drivers.md] | A command that is not read-only causes a request (#7) [drivers.md], unless an allow rule of the user settings permits it [vendor] | Only through a command that the user allowed |
| Claude Code, Edit in worktree | The same as Ask [vendor]; not tested in this project (PRD 6.4 after PR #539) | A request [drivers.md] | The same as Ask [drivers.md] | The same |
| Claude Code, Full auto | Yes | Yes | Yes | As the OS permits (below) |
| Codex, Ask | Yes: the sandbox limits writes only [drivers.md] ("Permissions (#12)", point 6) | Blocked by the sandbox, or a request [drivers.md] | The app sends `networkAccess: false` [code]. That a sandboxed command cannot reach `127.0.0.1` is [not tested]. A command that the user accepts runs with no sandbox [drivers.md] | Not with the sandbox [not tested]; with an accepted command, as the OS permits |
| Codex, Edit in worktree | Yes [drivers.md] | Blocked outside the working directory and `$TMPDIR` [drivers.md] | The same as Ask | The same as Ask |
| Codex, Full auto | Yes | Yes | Yes (no sandbox) | As the OS permits |
| Moderator (each CLI) | Codex: a read limit to its folder and the system paths (#422) [drivers.md]; Claude: as Ask | The supervisor denies each request [code] | Codex: no shell tool [code]; Claude: each request denied [code] | No |

What the OS permits to a process of the same account with no sandbox [not tested in this app; OS facts]:

- **Read another process's memory.** Windows: usually yes (same account and same integrity level). Linux: depends on the kernel setting of `ptrace` (Yama); many distributions refuse it for a process that is not a child, some permit it. macOS: refused for a signed program with the hardened runtime, unless the user turned on the developer tools access.
- **Read another process's environment.** Yes on each system for the same account (also a sandboxed Codex command on Linux, which reads the `proc` files [not tested]). This is why section 5.1 rejects a token in a variable.
- **Read the TCP table with the owner of each socket.** Yes on each system for the processes of the same account (section 7.3).

### 4.4 What the app controls and what it does not

The app controls: where the token goes (file, pipe, variable), when it is valid, what the bus accepts, the preset and the sandbox settings that the drivers send, and the launch files. The app does not control: the sandbox of each CLI (only its settings), what the OS permits between processes of one account, what a CLI writes to its own folders, and each command that the user accepts in the approvals tray.

An agent on Full auto, and each command that runs with no sandbox (an accepted command of Codex, a command after "Allow once" or under an "Always allow" rule), acts with all the rights of the user. It can change the programs and the settings that the other agents start with, and the database of the app. No rule inside the app stops that (section 6.3).

## 5. Options

### 5.1 A: keep the token out of files that another agent can read

| Option | What it protects | What it does not protect | Cost | Risk and CLI support |
| --- | --- | --- | --- | --- |
| A1. Remove the Claude launch file after the start check sees the bus `connected` | P2 shrinks from the life of the process to the start (about 0.2 to 1 s; the first `mcp_status` showed `connected` 160 to 390 ms after the start [drivers.md]) | A reader that reads in the start window. P4, P7 | Small: one remove in the Claude driver | The CLI must not read the file again (a reconnect, a later request). [drivers.md]: "The spike did not test if the file can be deleted earlier." The vendor page says that the CLI reconnects and runs a `headersHelper` again at each reconnect [vendor]; it does not say if it reads the file again. Spike S1 |
| A2. Give the file through an inherited pipe (a path such as `/dev/fd/<n>`) | No file at rest. A pipe is empty after the CLI read it | P4. Windows has no such path | Medium: a new descriptor through `process/` on Unix; no Windows form | [not tested]: that the CLI reads a pipe path for `--mcp-config`, and does not read it again. Platform-specific |
| A3. A variable: `${VAR}` in the `url` or `headers` of the Claude entry [vendor]; `bearer_token_env_var` or `env_http_headers` of Codex [vendor] | No file at rest | The environment of a process is readable by the same account on each system (section 4.3), and each command of the agent inherits it. Codex: one app-server for all members, so one variable cannot hold one token for each member | Small for Claude; not possible for Codex with one process | Worse than the file of today. Rejected |
| A4. A helper command that prints the header at each connection (`headersHelper` of Claude Code, `http_headers_helper` of Codex [vendor]) | The token can be made at the connection | The helper is a child of the CLI, as each command of the agent is: the core cannot tell them apart without D1 | Medium: a subcommand of the app binary, a second channel to the core | The helper is a program that the CLI starts, not through `process/`. Rejected |
| A5. A one-use token: valid for one `initialize`, then an MCP session ID binds the client | A token that was used is worthless | A reader that is faster than the CLI. A CLI that sends a new `initialize` after an error loses the bus | Large: the bus goes from stateless to sessions, with expiry (`docs/design.md`, section 5.1 chose stateless for this reason) | [not tested] when each CLI sends a new `initialize`. Rejected |

### 5.2 B: bind the token to the process

| Option | What it protects | What it does not protect | Cost | Risk and CLI support |
| --- | --- | --- | --- | --- |
| B1. A peer check on loopback TCP: the client end of the connection must belong to the process that the driver bound to the token (section 7) | Use of a token from each other process, on each preset and each system, also a child of the CLI (a command of the agent) | Code that runs inside the bound process (section 6.3). Codex: all Codex members share one app-server process (section 7.6) | Medium: one lookup function for each system in `process/platform*`, a bind step in each driver, a check in the bus | No CLI change: the CLIs keep the HTTP URL [drivers.md]. [not tested]: that the process that opens the connection is the CLI process itself (Claude Code) and the app-server (Codex), and not a helper process or a proxy. Spike S1 |
| B2. A local socket (Unix socket, named pipe) with a peer check, through a stdio proxy (`aichatrooms bus-proxy`, PRD 9) | The same as B1, with a peer check that the OS gives on the socket | The proxy is a child of the CLI, as each command of the agent is. The proxy needs its own secret to prove its member, which then is in its environment or in a file | Large: the proxy subcommand, a second transport, the CLI starts the proxy outside `process/` | Both CLIs accept a stdio server [drivers.md], but the proxy adds a hop and a process that the app does not start. Rejected for v0.2.0 |
| B3. A check that the peer process is in the process tree of the member | Use from another member's tree | A command of the agent is in its own tree; a command of a Codex agent is in the tree of the shared app-server, so the tree of each Codex member is the same | Large: a walk of the tree at each connection | Weaker than B1. Rejected |

### 5.3 C: short-lived tokens

The token is already new at each start of a process (section 3.1), and it is revoked at each stop and each replace. A shorter life needs a new configuration in the CLI while it runs: Claude Code reads its MCP configuration only at its start [drivers.md], and a Codex thread gets its configuration at `thread/start` and `thread/resume` only [drivers.md]. A rotation would thus need a new process or a resume for each rotation, and a reader can read each new token as fast as the CLI. Rejected: no gain against a reader that reads all the time.

### 5.4 D: means of the OS

| Option | Why it is or is not in scope |
| --- | --- |
| D1. A separate OS account for each agent | Needs admin rights to make accounts, a login of each CLI in each account (the subscription login is in the home folder or the key store of the account), and the right owner for each worktree. Not in scope for a desktop app that the user installs with no admin step |
| D2. The sandbox of each CLI denies reads of the data directory | Codex permission profiles can deny reads of a path [vendor], but a `sandbox` parameter replaces the profile with the legacy sandbox [drivers.md] (#422), and the agents use the `sandbox` parameter on each preset. Claude Code can make its file tools refuse paths outside the working directories [vendor], but that does not cover shell commands, and it changes the presets. Useful later as a second layer for the data of the app (section 1, out of scope). Not needed for the identity with B1 |
| D3. A sandbox of the app around each CLI (Seatbelt, Landlock, a job object with a restricted token) | The CLI itself must read the files of the user (its login, its settings, the repository). A sandbox that keeps the data directory out and lets the rest in exists only as a deny list, which Landlock does not give, and the macOS tool for it is deprecated. Large, platform-specific, and it can break each CLI update. Not in scope |

### 5.5 Comparison

| Option | Stops R | Stops U | Each preset | Each system | CLI dependency | Size |
| --- | --- | --- | --- | --- | --- | --- |
| A1 | Mostly (Claude) | No | Yes | Yes | Spike S1 | S |
| A2 | Mostly | No | Yes | Not Windows | Not tested | M |
| A3 | No | No | Yes | Yes | Tested by vendor docs only | S |
| A5 | Partly | Partly | Yes | Yes | Not tested | L |
| B1 | No | Yes | Yes | Yes | Spike S1 | M |
| B2 | No | Partly | Yes | Yes | Tested in part | L |
| D2 | Partly | No | Not Full auto | Yes | Beta (Codex) | M |

## 6. Recommendation

### 6.1 The change

The smallest change that keeps the identity out of reach of the other agents on each preset where that is possible:

1. **R1 (B1): bind each token to one process.** The bus serves a request with a valid token only when the OS shows that the client end of its TCP connection belongs to the process that the driver bound to that token. Fail closed. Section 7.
2. **R2 (A1): remove the Claude launch file after the start check**, when spike S1 shows that the CLI does not read it again. Section 8.1.
3. **R3: loopback goes around a proxy.** Each CLI gets `127.0.0.1` and `localhost` in `NO_PROXY` and `no_proxy`. Section 8.2.
4. **R4: the text.** PRD 9 and 12, the README "Known limits" (or the page of the documentation site that replaces it, PR #539), and `docs/drivers.md` say what is true after R1 to R3 (section 10).

R1 alone stops the use of a copied token on each preset. R2 makes the copy rare for Claude Code. R3 closes P13 and keeps R1 from breaking the bus for a user with a local proxy.

### 6.2 What it gives on each preset

| Preset | Read the token of another member | Use it from a process of the agent |
| --- | --- | --- |
| Ask, Edit in worktree (each CLI) | Claude: only in the start window (R2); Codex: no file | Refused (R1) |
| Full auto (each CLI), and each command with no sandbox | Claude: only in the start window (R2); Codex: no file | Refused (R1), unless the agent runs code inside the bound process (6.3) |
| Moderator | The moderator has no repository work and each request is denied: no change | Refused (R1) |

### 6.3 What stays not possible

These limits stay after R1 to R3. The PRD and the README say them (section 10):

1. **Code inside the bound process.** A process of the same account that can read or change the memory of the CLI process of another member, or attach a debugger to it, can act as that member. Windows permits this to the same account by default; Linux permits it when the `ptrace` setting of the kernel permits it; macOS refuses it for a CLI with the hardened runtime unless the user turned on the developer tools access [not tested for each CLI].
2. **A change of what the CLI starts with.** An agent that can write outside its worktree (Full auto, an accepted command of Codex, a command after "Allow once" or under an "Always allow" rule) can change the program of a CLI, its settings and plugins in the folders of the user, or the files that the login shell reads. The next start of another agent then runs that code as the bound process. The app cannot tell such a start from a normal start.
3. **The database of the app.** The same agents can write to the database of the app directly. That is not a use of a token, but it has the same effect: a row that no member sent. Each agent that can read the data directory (Full auto, and the Codex sandbox of Ask and Edit in worktree) can read each transcript (PRD 12; not changed by this design).
4. **One Codex process for all Codex members.** R1 binds a Codex token to the shared app-server. A Codex agent that could make the app-server open an MCP connection with a URL of its choice would pass the check for that token. The MCP isolation of PRD 12 keeps each other server off, and the start check sees a server that a configuration file adds before the start. This is a small rest that one app-server for each member would close (not proposed: PRD 2, D11).
5. **The start window of Claude Code** (with R2): a reader that reads the launch file in the about 1 s between the write and the remove gets the token. With R1 it cannot use it.
6. **A socket that the CLI gives away.** A process that gets the open bus connection of the CLI process (an inherited or passed socket) can write on it. That needs a fault in the CLI [not tested].

In short: on Ask and Edit in worktree, the moderator is a boundary against the other agents for the bus. On Full auto, and for each command that runs with no sandbox, it is not: such an agent acts with all the rights of the user.

## 7. Design of R1: the peer binding

### 7.1 The rule

A request reaches `rmcp` only when all of these are true. The order keeps the rule of `docs/design.md`, section 5.1: a caller with no valid token learns nothing and makes the server wait for nothing.

1. The path has a live token (as today). Else `404` at once.
2. The token has a bound process. When it has none yet, the request waits at most `BIND_WAIT` (new, 2 s) for the bind (section 7.2). Then `404`. Only a holder of a valid token can make the bus wait, and the wait counts against `MAX_MEMBER_REQUESTS` of that member.
3. The bound process is alive with the same start time (`platform::check` gives `Same`). Else `404`.
4. The client end of the connection (the remote address of the accepted socket) belongs to the bound process (section 7.3). Else `404`.
5. The checks of today: `Host`, no `Origin`, `POST`, `MAX_MEMBER_REQUESTS`.

The bus caches the result of steps 3 and 4 for each pair of connection and member, for the life of the connection: one lookup for each new connection of a member, not one for each request. A connection can carry requests of more than one member (the app-server of Codex can use one connection for two threads [not tested]), so the cache key is the pair, and each new member on a connection gets its own lookup.

### 7.2 The bind

The bus makes a bind slot with each token. The `BusUrl` that `issue` returns carries the slot, so no new parameter goes through the supervisor. The driver binds the slot to the process that opens the bus connection of this launch:

- **Claude Code:** the CLI process of the member. The driver binds right after `spawner.spawn` returns, before its first `await` (`drivers/claude/driver.rs`, `Session::spawn`). The CLI connects after its own start (160 to 390 ms in the spike [drivers.md]), and `BIND_WAIT` covers a slower bind.
- **Codex:** the `codex app-server` process that gets the thread. The driver binds before it writes `thread/start` or `thread/resume` with the URL, so the app-server cannot connect before the bind.
- **FakeDriver:** a fake bus that calls `BusServer::call` needs no bind. A fake bus over HTTP runs in the test process, so the fake binds the test process (`BusPeer::bind_own_process`, only with `cfg(test)` or the feature `test-support`).

A slot takes one bind. A second bind with another identity is refused, and the first stays: one token, one process. A revoke drops the slot with the token. A new start gets a new token and a new slot.

The identity is `process::platform::ProcessIdentity` (pid and start time). `ChildControl::identity` (new) gives the identity of the leader that `process/` recorded, so no driver reads OS facts itself.

### 7.3 The lookup on each system

One function in `process/platform.rs`, with one form in each system file (AGENTS.md: platform code only there):

```rust
/// New (#431). `true` when `owner` holds a TCP socket with the local
/// address `client` and the remote address `server`, both IPv4 loopback.
/// The caller checks the identity first (`check`); this function reads the
/// sockets of the pid. An error means "cannot tell": the bus refuses.
pub fn holds_loopback_connection(
    owner: &ProcessIdentity,
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<bool>;
```

| System | Way | Rights | Source |
| --- | --- | --- | --- |
| Linux | Find the socket inode of the connection in `/proc/net/tcp` (local `client`, remote `server`, state established), then look for `socket:[<inode>]` among the links in `/proc/<pid>/fd`. No `unsafe` | The same account can read the `fd` links of its own processes. A kernel with `hidepid` does not hide own processes | [not tested] in this app |
| macOS | List the descriptors of the pid (`proc_pidinfo` with `PROC_PIDLISTFDS`), then read each socket descriptor (`proc_pidfdinfo` with `PROC_PIDFDSOCKETINFO`) and compare the local and remote ports and addresses. `unsafe` FFI in `platform/unix.rs` only, or a crate that wraps it (the issue checks `libc` first, which the project already uses) | The same account can read the descriptors of its own processes (as `lsof` does with no admin right). That this works for a CLI with the hardened runtime from a signed app is [not tested] | [not tested] |
| Windows | `GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_CONNECTIONS` for IPv4, then find the row with the local `client` and the remote `server`, and compare its owner pid. `unsafe` in `platform/windows.rs` only. New `windows-sys` features: `Win32_NetworkManagement_IpHelper`, `Win32_Networking_WinSock` | Each user can read the table | [not tested] |

The bus binds `127.0.0.1` only (`docs/design.md`, section 5.1), so each peer is IPv4 loopback. A peer that is not IPv4 loopback is refused.

### 7.4 Cost

One lookup for each new connection of a member. A CLI keeps its connection open between requests (`IDLE_LIMIT` 30 s), so a busy agent makes few new connections. The Linux form reads one `proc` table and the links of one process. The macOS form reads the descriptors of one process (a CLI has some hundred). The Windows form reads one table of the system. Each is less than a few milliseconds [not tested]. The lookup runs on a blocking thread (`spawn_blocking`) with a time limit (`LOOKUP_LIMIT`, new, 1 s), so it never holds the serve loop. A lookup over the limit counts as "cannot tell" (refuse).

### 7.5 What the user and the log see

- A refused request with a valid token gets `404` with no body, as an unknown token. The caller learns nothing more.
- The bus writes one warning for each token at the first refusal: the member ID and the kind (`peer_not_bound`, `peer_gone`, `peer_other_process`, `peer_unknown`). No token, no address, no pid of another process.
- The bus tells the supervisor (`BusEvent::PeerRefused`, new, through the existing event path of the core), and the supervisor shows one member warning (`Effect::MemberWarning`): "The bus refused a request with the identity of this agent from another program." (proposed). At most one for each token.
- When the refused request is the start connection of the CLI itself (spike S1 failed on a system), the start check of the driver fails with `StartCheck::BusConnection`, as today for a bus that is not connected. The warning above tells the user why.

### 7.6 Codex: one process for all members

R1 binds each Codex token to the same app-server identity. The check then proves "the app-server sent it", not "the thread of this member sent it". This is enough against each agent command, because each command is a child process with its own pid. Section 6.3, point 4, gives the rest.

When the app-server exits, the driver starts a new one, and each Codex member starts again with a new token (as today), so no slot keeps the old identity.

### 7.7 Replace and revoke

No change of the order of `docs/design-m5.md`, section 10.2. The revoke drops the token and its slot at once. The process of the old moderator then gets `404` for each request, as today. The new actor issues a new token, and its driver binds the new process.

### 7.8 External members (deferred)

An external member has no process that the app started, so R1 cannot apply. A later design for external members must give its own binding (for example a local socket with a peer check) and must not weaken R1 for the members that the app drives.

## 8. Design of R2 and R3

### 8.1 R2: remove the Claude launch file after the start check

- When the start check of `docs/design.md`, section 5.4 sees `room` as `connected` and as the only server, the driver removes `mcp.json` from the launch folder. The folder and the instruction file stay until the process exits, as today.
- A failed start removes the folder, as today.
- `--mcp-config` keeps the path in the arguments. The path names a file that no longer exists; that holds no secret.
- Condition: spike S1 shows that the CLI does not read the file again after its start: not at an MCP reconnect (the control request `mcp_reconnect` when the CLI has it, or a bus that refuses and then accepts one request), not at a compaction, not at a change of the model. If the CLI reads it again, R2 is dropped, and R1 alone holds. The owner decides this with the result of S1 (section 13).

### 8.2 R3: loopback goes around a proxy

- Each driver adds `127.0.0.1,localhost` to `NO_PROXY` and to `no_proxy` in `extra_env`, after the value of the user, with a comma. A value that already holds both names stays.
- Reason: a CLI that honours `HTTP_PROXY` for an `http://127.0.0.1` URL sends the token to the proxy (P13). With R1, a local proxy is a process other than the CLI, so the bus refuses it, and the agent has no bus.
- Each command of the agent inherits the variable. The only effect is that a loopback request of a command does not go through a proxy.
- Spike S1 records what each CLI does with a proxy variable and with no `NO_PROXY` [not tested].

## 9. Contract changes

### 9.1 `drivers/mod.rs`

```rust
/// A URL that holds a member token, with its bind slot (#431).
/// `Debug` and `Display` print `<bus url>`. `PartialEq` compares the URL only.
#[derive(Clone)]
pub struct BusUrl {
    url: String,
    peer: Arc<BusPeer>,
}

impl BusUrl {
    /// Wraps a URL. Only the bus makes one with a shared slot
    /// (`TokenTable::issue`). Tests make one with a slot that nobody reads.
    pub fn new(url: String) -> Self;
    /// The URL itself. Use it only to give it to the CLI.
    pub fn expose(&self) -> &str;
    /// New (#431): the slot that the driver binds.
    pub fn peer(&self) -> &BusPeer;
}

/// New (#431): the process that may use one token.
#[derive(Debug, Default)]
pub struct BusPeer { /* OnceLock<ProcessIdentity>, tokio::sync::Notify */ }

impl BusPeer {
    /// Binds the token to `process`. One bind for each slot.
    ///
    /// # Errors
    ///
    /// `DriverError::Protocol` when the slot holds another identity.
    pub fn bind(&self, process: ProcessIdentity) -> DriverResult<()>;
    /// The bound identity, if any.
    pub fn bound(&self) -> Option<ProcessIdentity>;
    /// Waits at most `limit` for a bind. The bus calls it.
    pub async fn wait_bound(&self, limit: Duration) -> Option<ProcessIdentity>;
    /// The FakeDriver binds the test process.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_own_process(&self) -> DriverResult<()>;
}
```

### 9.2 `process/`

```rust
// process/manager.rs
impl ChildControl {
    /// New (#431): the identity of the leader that `process/` recorded.
    pub fn identity(&self) -> ProcessIdentity;
}

// process/platform.rs (one form in platform/unix.rs, one in platform/windows.rs)
pub fn holds_loopback_connection(
    owner: &ProcessIdentity,
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<bool>;
```

### 9.3 `bus_mcp/`

```rust
// bus_mcp/server.rs
/// New (#431): the longest wait of a request with a valid token for its bind.
pub const BIND_WAIT: Duration = Duration::from_secs(2);
/// New (#431): the longest time of one peer lookup.
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(1);

/// New (#431): the owner check of a connection. Production uses the OS
/// (`process::platform::holds_loopback_connection`); tests give a fake.
pub trait PeerLookup: Send + Sync {
    fn holds(&self, owner: &ProcessIdentity, client: SocketAddrV4, server: SocketAddrV4)
        -> std::io::Result<bool>;
}

impl BusServer {
    /// Unchanged signature: uses the OS lookup.
    pub async fn start(hub: HubHandle, store: Store) -> Result<Arc<Self>, BusError>;
    /// New (#431): with another lookup. Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn start_with_lookup(
        hub: HubHandle, store: Store, lookup: Arc<dyn PeerLookup>,
    ) -> Result<Arc<Self>, BusError>;
}

/// New (#431): the reason of a refusal with a valid token. In the log and in
/// `BusEvent::PeerRefused` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRefusal { NotBound, Gone, OtherProcess, Unknown }

// bus_mcp/tokens.rs
// `Entry` keeps `Arc<BusPeer>` next to the hash. `lookup` returns the
// `MemberRef` and the slot. `issue` makes the slot and puts it in the `BusUrl`.
```

`BusEvent::PeerRefused { member: MemberId, reason: PeerRefusal }` (new) goes to the supervisor through the path that the issue chooses in `state.rs` (one channel from the bus to the supervisor manager). The supervisor shows one member warning for each token. No new Tauri command and no new Tauri event: the member warning uses the existing `member://changed` path. No migration.

### 9.4 Drivers

- `drivers/claude/driver.rs`: `Session::spawn` binds `cfg.bus_url.peer()` to `child.control.identity()` before its first `await`. After the start check sees the bus `connected`, the driver removes `mcp.json` (R2, only when S1 passed).
- `drivers/codex/`: the server keeps the identity of the app-server; the driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`.
- Both: `NO_PROXY` and `no_proxy` in `extra_env` (R3), with one shared helper in `drivers/mod.rs` (new: `fn loopback_no_proxy(env: &AgentEnv) -> [(String, String); 2]`).
- `drivers/fake.rs`: binds the test process at `start` and `resume` with `bind_own_process`.

### 9.5 Rules that change

| Document | Rule | Change |
| --- | --- | --- |
| `docs/design.md`, section 5.1 | "The boundary is loopback and the member token." | The boundary is loopback, the member token and the process that the driver bound to the token |
| `docs/design.md`, section 5.1 | "this is safe only because no step before the `404` waits" | A request with a valid token can wait at most `BIND_WAIT` for its bind. A request with no valid token still waits for nothing |
| `docs/design.md`, section 5.4 | The Claude launch file is removed when the process exits | It is removed after the start check (R2), and the folder when the process exits |
| PRD 9, PRD 12 | Section 10 | Proposed text |

## 10. PRD and README text (proposed, not applied)

### 10.1 PRD 9, "Requirements"

Add after the first point:

> - (v0.2.0, #431) A token is usable only by one process: the driver binds it to the process that opens the bus connection of the member (the Claude Code process of the member, or the `codex app-server` process that holds its thread). The bus serves a request only when the OS shows that the client end of its loopback connection belongs to that process, and refuses it with `404` when it cannot tell. `docs/design-agent-identity.md` gives the rule.

Change the point "The bus URL holds the member token. ... The Claude driver writes it to a configuration file with mode 0600 in a directory with mode 0700, and removes the file when the process exits." to:

> The Claude driver writes it to a configuration file with mode 0600 in a directory with mode 0700, and removes the file when the start check sees the bus connected (#431).

(The last sentence only when spike S1 passed.)

### 10.2 PRD 12, replace "The member token is not private between agents"

> - **The bus identity of an agent** (issue #431). Each agent runs as the OS user of the app. The token of a member is usable only by the process that the app started for that member (PRD 9). A copy of the token in another process, also in a command of an agent, gives no access. The Claude launch file holds the token only during the start of the process; a Codex token is in no file of the app. What stays: a program of the same OS user that can read or change the memory of the CLI process of another member can act as that member (Windows permits this by default; Linux when the `ptrace` setting permits it; macOS refuses it for a signed CLI unless the user turned on the developer tools access). An agent that can write outside its worktree (Full auto, an accepted command of Codex, "Allow once", an "Always allow" rule) can change the programs and the settings that the other agents start with, and the database of the app. So on Ask and Edit in worktree the moderator is a boundary for the bus against the other agents; on Full auto it is not. All Codex members share one app-server process, so the check proves the process, not the thread. An agent that can read the data directory can still read each transcript.

In "The gate (M5)", change "and with the token of the moderator an agent could decide its own messages" to "and an agent that acts with all the rights of the user could act as the moderator (see "The bus identity of an agent" above)".

### 10.3 README "Known limits" (or the page "Known limits and troubleshooting" of the documentation site, PR #539)

Replace the point about the bus identity with:

> - The bus identity of an agent works only from the program that the app started for that agent. An agent on Full auto, or a command that you allowed to run with no sandbox, acts with all the rights of your user account: it can change the programs and settings that the other agents start with, and so act as another agent, also as the moderator. On Windows, each program of your account can also read the memory of another program of your account. Use Full auto only in rooms where you trust each agent (issue #431).

### 10.4 `docs/drivers.md`

A new section "The bus identity (#431)" with the result of spike S1, and two new rows in "Send again on each start and resume" only if S1 shows a need. The "Never log" row of the Claude MCP configuration file changes to "Delete it after the start check (#431), else after the process exits".

## 11. Test plan

### 11.1 Unit and integration tests (no real CLI)

Bus (`bus_mcp/server.rs` tests, with a fake `PeerLookup`):

- A bound token from the bound process: the tool runs.
- A bound token from another process: `404`, no tool runs, the hub gets no command, one warning, one `PeerRefused`.
- A token with no bind: the request waits, and a bind in `BIND_WAIT` lets it run; no bind gives `404` after `BIND_WAIT` (tokio time).
- An unknown token: `404` at once, with no wait and no lookup.
- A lookup error and a lookup over `LOOKUP_LIMIT`: `404` (fail closed).
- A bound process that is gone or reused (start time differs): `404`.
- One lookup for each pair of connection and member; a second member on the same connection gets its own lookup.
- A revoke, then a request on an open connection that was proven: `404`.
- A second bind with another identity: refused, and the first one holds.
- The warning and `PeerRefused` come one time for each token.
- The property test of the bus connections (`docs/design.md`, section 5.1) keeps its rules with the peer check on.

Platform (`process/platform/*` tests, CI on macOS, Linux and Windows):

- The test process opens a loopback connection: `holds_loopback_connection` is true for its own identity and the right addresses.
- The same with a wrong port, a wrong remote address, a dead identity, and a reused pid (start time differs): false.
- A child process (a test helper of `test-support`) opens the connection: false for the parent, true for the child.

Drivers (fake CLIs, as in `tests/claude_driver.rs` and `tests/codex_driver.rs`):

- Claude: the slot is bound to the identity of the started child before the first control request.
- Codex: the slot is bound to the app-server identity before the `thread/start` line is written (order test on the fake server).
- R2: after `SessionReady`, `mcp.json` is gone and the launch folder exists; after the exit, the folder is gone. A failed start removes the folder.
- R3: `extra_env` holds `NO_PROXY` and `no_proxy` with the value of the user and the two names, one time.

Architecture (`tests/architecture.rs`):

- `BusPeer::bind` is called only in `drivers/claude/`, `drivers/codex/` and `drivers/fake.rs`.
- `holds_loopback_connection` has `unsafe` only in `process/platform/`.

Scenario: the M1 and M5 scenario tests with an HTTP fake bus pass with the FakeDriver bind, and a fake agent that sends with the token of another member gets `404` (`tests/m5_scenario.rs`, a new case: an agent cannot decide a gate item with the token of the moderator from its own connection).

### 11.2 Spike and live checks (the owner approves each run)

**S1: the bus connection of each CLI (no turn, no login).** A live test file `live_identity.rs` (new). It starts the real CLI through `process/` with a throwaway `CLAUDE_CONFIG_DIR` or `CODEX_HOME` (as `live_codex_trust` does; with no login a Claude process still answers control requests, and a Codex thread starts [drivers.md]), and a real bus with the peer check in record mode (the test records the owner of each connection and does not refuse). It spends no turn. Checks:

1. The owner of each bus connection is the CLI process (Claude Code) and the app-server (Codex), on the version of the run.
2. Claude: after the start check, remove `mcp.json`; then force a reconnect (the control request `mcp_reconnect` when the CLI has it, else a bus that refuses one request): the CLI connects again with no file. If the CLI cannot reconnect with no turn, record that, and R2 waits for a run with turns.
3. After the run, search the throwaway folders of each CLI for the token text (P12). Report only "found" or "not found" and the file kind, never the content.
4. With `HTTP_PROXY` set to a local test listener and no `NO_PROXY`: does the CLI send the bus request through it (P13)? Then with R3: no.

Run on macOS by the owner or with the standing approval of live runs. Windows: optional, by the owner at a Windows machine. Linux: no run; the result is "not verified on Linux", as for the other Linux items (`docs/design-m4.md`, section 11.5).

**L1: the end-to-end check (optional, about 2 real turns).** A room with one Claude agent and one Codex agent on Edit in worktree: each agent calls `members`, which works through R1. The owner decides if this run is needed; S1 and the existing live tests cover the start path.

No live check tries to take an identity. The refusal path is proven by the unit tests with a fake lookup and by the platform tests.

## 12. Windows and Linux

- **Windows:** the lookup uses `GetExtendedTcpTable` (section 7.3). Memory of another process of the same account is readable by default, so limit 6.3 point 1 is wider there, and the README says so. The Claude CLI can be `node.exe` with a script (`docs/windows.md`, "The environment and the CLI discovery"): the bound process is the `node.exe` that `process/` started, and S1 on Windows must show that it is also the owner of the connection. The private access list of the launch file (`docs/windows.md`, "Private files") keeps other accounts out, as today. `docs/windows.md`, "Not verified on Windows", gets one line: "The owner of the bus connection of each CLI (S1 of #431)".
- **Linux:** the lookup reads `/proc` (no `unsafe`). The `ptrace` setting of the distribution decides limit 6.3 point 1. An AppImage changes nothing: the lookup reads the sockets of the CLI process, which the core starts through `process/`. `docs/design-m4.md`, section 11.5, "Not verified on Linux", gets one line for S1.
- **macOS:** the lookup reads the descriptors of the CLI process with `libproc` calls. That a signed app can read the descriptors of a CLI with the hardened runtime of the same account is the first item of S1.

## 13. Decisions for the owner

| # | Decision | Recommendation | With no answer |
| --- | --- | --- | --- |
| O1 | Accept R1: a token works only from the process that the app started for that member, and the bus refuses when it cannot tell (fail closed). A CLI version that opens the bus from a helper process then loses the bus until the app follows | Yes | Build R1 as written |
| O2 | Run spike S1 on macOS (no turn, no login, throwaway CLI folders). Optional: S1 on Windows at your machine | Yes for macOS; Windows when you can | Issue 1 waits; issues 2 to 4 can start, issue 5 waits for S1 |
| O3 | R2: remove the Claude launch file after the start check, if S1 shows that the CLI does not read it again | Yes | Build R2 when S1 passed; else keep the file to the exit |
| O4 | R3: add `127.0.0.1,localhost` to `NO_PROXY` and `no_proxy` of each agent (also seen by the commands of the agent) | Yes | Build R3 |

## 14. Not verified

Each item is [not tested] in this project. The issues name the test or the spike that closes it.

- The owner of the bus connection of each CLI is the CLI process (Claude Code) and the app-server (Codex), on each system (S1).
- Claude Code does not read the MCP configuration file again after its start (S1).
- A CLI writes the bus URL to a file of its own folders (S1, check 3).
- A CLI sends a loopback request through a proxy of `HTTP_PROXY` (S1, check 4).
- A signed app on macOS can read the descriptors of a CLI with the hardened runtime of the same account (S1, platform tests in CI cover the test process only).
- A sandboxed Codex command (`networkAccess: false`) cannot open a TCP connection to `127.0.0.1`. R1 does not depend on it.
- Claude Code on Edit in worktree asks before a read outside the working directory (PRD 6.4 after PR #539). R1 does not depend on it.
- The memory rules of each OS for each CLI (section 4.3).
- The cost of one lookup (section 7.4).
- One connection of the Codex app-server can carry requests of two threads (section 7.1). The cache key covers both cases.

## 15. Issues

`docs/design-agent-identity-issues.md` has the issues, with the files that each one owns.
