# Engineering design: a private bus identity for each agent (#431)

This document fixes the contracts for issue #431: the bus identity of an agent (its member token) must be out of reach of the other agents, on each permission preset where that is possible. It adds to `docs/design.md` (section 5, the bus) and to the designs of M2 to M5 and of the agent view. They stay valid where this document does not change them. Section 9 names each contract that this document changes.

**Scope of the release.** The work ships in v0.2.0 only when the owner accepts R1 (section 13, O1). Spike S1 comes first, costs no turn, and its result can stop the build before any product code (section 15). R2 and the member warning can wait for a later release (section 6.1).

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (`docs/design-agent-identity-issues.md`).
- Each answer with the mark "(proposed)" is a recommendation of this design. The owner may change it. Build it as written, and tell the owner before you change it.
- The code facts were checked against `develop` at commit `6c95d1a`. A name that does not exist yet has the mark "new".
- Each statement about the present state has a source: **[code]** (read in the code at `6c95d1a`), **[drivers.md]** (a tested answer in `docs/drivers.md`), **[vendor]** (the current vendor documentation or source, read on 29 and 30 December 2026), **[review probe]** (the probe of the security review of PR #548 on macOS, with no real CLI), or **[not tested]**.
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
- External members (deferred, PRD 6.5), and the stdio proxy `aichatrooms bus-proxy` (PRD 9, not built). Section 7.9 says what a later design must do for them.
- Remote access of the phone app (`docs/design-phone.md`). It is a separate server and never takes a member token. This design does not change it.

## 2. Decisions (proposed)

| # | Question | Answer | Reason |
| --- | --- | --- | --- |
| D1 | What makes a token private enough | A token is usable only by one process: the process of the CLI that opens the bus connection of the member (section 7.2). A copy of the token in another process gives no access | Reading cannot be stopped on each preset (section 4). Use can be stopped on each preset, by a check that the core makes itself |
| D2 | How the bus knows the process of a connection | It asks the OS who owns the client end of the loopback TCP connection, and compares that with the process identity (pid and start time) of the bind (section 7.3) | The CLIs connect to an HTTP URL on loopback. No CLI needs a change. The OS tables are readable by the user of the core on each system [vendor docs of each OS; review probe on macOS] |
| D3 | Which process is bound | The process that the app started (the leader), or one direct child of it, learned from the first bus connection before the start check ends; then sealed. Never a process tree (section 7.2; owner decision O3) | An npm install starts a launcher, and the real CLI can be its child (P1-1 of the review). Each command of an agent is a child of the CLI, so a tree rule would let each command in |
| D4 | What happens when the check cannot decide | The bus refuses the request (`404`, as for an unknown token). Fail closed. No setting, switch or variable turns the check off (owner decision O6) | A check that lets a request through on an error, or that a setting can turn off, is no check |
| D5 | Proxy variables of the user | Each CLI gets `NO_PROXY` and `no_proxy`, both set to the union of the two values of the user, plus `127.0.0.1` and `localhost` (section 8.2; owner decision O7) | A CLI that sends a loopback request through a proxy gives the URL to the proxy, and with D1 such an agent loses the bus |
| D6 | The launch file of Claude Code | Can wait (R2, section 8.1; owner decision O8) | After R1, a copied token cannot be used. R2 keeps the token out of file copies (backups, sync) and is a second layer only |
| D7 | Token in a variable, a helper command, a pipe or a one-use exchange | Not in this design (section 5.1) | Each one keeps the token readable or adds a CLI dependency, and D1 makes them unnecessary |
| D8 | A separate OS account or a sandbox of the app for each agent | Not in v0.2.0 (section 5.4) | Each needs admin rights or a login of each CLI for each account, or limits that the CLIs do not give for each preset |
| D9 | A second CLI process that calls the bus for the same member (a helper process, a subagent in its own process) | Refused by design. The start check or the first tool call fails with a clear error (section 7.5) | One token, one process. The live checks of section 11.2 find such a CLI feature before a release |
| D10 | What the user sees | A clear error on the member when the check refuses the CLI itself, with the cause and a next step; one warning in the log for each token. A member warning for a refused copy can wait (section 7.5) | The user must be able to repair a refused start. A warning for each copy is useful, not needed for the rule |

## 3. The present state

### 3.1 How the identity is made and checked

- The token is 32 random bytes from the OS, written as 64 lowercase hex characters. The bus keeps only the SHA-256 hash, in memory (`bus_mcp/tokens.rs`, `TokenTable`). **[code]**
- The supervisor calls `BusEndpoints::issue` before each `start` and each `resume` of a driver. A new token revokes the earlier one. A replace of the moderator revokes the token before the old process stops (`docs/design-m5.md`, section 10.2). **[code]**
- One exception to "one token for each process": when Claude Code refuses `--thinking-display` (#490), `ClaudeDriver::open` starts the CLI a second time with the same `LaunchConfig`, so with the same token. The first process has exited before the second one starts (`refused_thinking` needs the exit). **[code]** (`drivers/claude/driver.rs`, `open`)
- The URL is `http://127.0.0.1:<port>/mcp/<token>`. The bus accepts each request whose path has a live token, from each local process. It checks the `Host` header, refuses an `Origin` header, accepts only `POST`, then takes a member slot (`MAX_MEMBER_REQUESTS`) (`bus_mcp/server.rs`, `handle`). It does not check which process sent the request. **[code]**
- `rmcp` runs stateless: no MCP session exists. Each request carries the token in its path. **[code]**
- `BusUrl` (`drivers/mod.rs`) prints `<bus url>` in `Debug` and `Display`. Only the bus makes one. **[code]**

### 3.2 Where the identity exists

"Same account" means each process of the OS user of the app, also each command of each agent, when no sandbox stops it. Section 4 says which sandbox stops what.

| # | Place | What | macOS | Linux | Windows | Source |
| --- | --- | --- | --- | --- | --- | --- |
| P1 | Memory of the core | The token text exists for a short time in `issue`, then in the `BusUrl` of the `LaunchConfig` of the member while its driver runs. The table keeps only hashes | Same account with the right to read the memory of the core (section 4.3) | Same | Same | [code] |
| P2 | Claude: the launch file `<data dir>/scratch/<member id>/claude-<uuid>/mcp.json` | The full URL with the token, as JSON. Mode 0600 in a folder with mode 0700 (Windows: a private access control list). The file exists from before the start of the process until the process exits: for the whole life of the agent process. A backup or a sync of the data directory while an agent runs copies it | Same account | Same account | Same account | [code] (`drivers/claude/launch.rs`, `write_launch_files`; `driver.rs`, `remove_launch_dir`) |
| P3 | Claude: the arguments of the process | Only the path of P2, not the token | Each local user can see the path in the process list | Same | Same | [code] |
| P4 | Claude: the memory of the CLI process | The URL, after the CLI read P2 | Same account with the right to read process memory | Same | Same | [drivers.md] (the CLI reads the file at its start) |
| P5 | Claude: the stdout pipe to the core | The `mcp_status` reply holds the URL in `config.url`. Only the core holds the read end. The driver never logs it above debug level | Only the core | Only the core | Only the core | [drivers.md] ("Never log"), [code] |
| P6 | Codex: the stdin pipe of `codex app-server` | `config.mcp_servers.room.url` in each `thread/start` and `thread/resume`. Only the core holds the write end, only the app-server (or its launcher) the read end | Only these | Same | Same | [code] (`drivers/codex/protocol.rs`) |
| P7 | Codex: the memory of the app-server process | The URL of each Codex member of each room: one app-server process serves all Codex members of a route | Same account with the right to read process memory | Same | Same | [code] (one process, PRD 2 D11) |
| P8 | Codex: the stdout pipe | Error texts about the bus server hold the URL. The driver removes the token before it logs or shows them | Only the core | Same | Same | [drivers.md], [code] (`redact_bus_url`) |
| P9 | Environment of each child | No token. Each agent child gets the child marker variable only from the app, and the driver variables (`ENABLE_TOOL_SEARCH`) | n/a | n/a | n/a | [code] |
| P10 | Loopback traffic | The URL path in each request | A process with the right to capture packets on loopback (an admin right on each system) | Same | Same | [not tested] (OS fact) |
| P11 | The log, the database, the export, the transcripts of the app | No live token: the drivers and the supervisor replace each live token (issue #361). PRD 12 lists the limits of the redaction (a token that an agent sends in a message) | n/a | n/a | n/a | [code], PRD 12 |
| P12 | Files that each CLI writes in its own folders (Claude Code: session files, MCP log caches, also in a cache folder outside its config folder; Codex: session files, logs, state database) | Unknown if a CLI writes the URL there. Claude Code hides the token in its own error text (`REDACTED`) [drivers.md]; that does not prove that no file holds the URL | Same account | Same account | Same account | [not tested] |
| P13 | A proxy of the user | When a CLI sends the loopback request through an HTTP proxy from `HTTP_PROXY` or `HTTPS_PROXY`, or from a proxy setting of the system (macOS network settings, Windows Internet options, a PAC file), the proxy gets the URL. The drivers set no `NO_PROXY` | The proxy | Same | Same | [code] (no `NO_PROXY`), [not tested] (the behaviour of each CLI) |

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
| Claude Code, Ask | A request for the file tools and for most read-only commands [vendor]. `ls` caused no request (#7) [drivers.md] | A request [drivers.md] | A command that is not read-only causes a request (#7) [drivers.md], unless an allow rule of the user settings permits it [vendor] | Only through a command that the user or a rule allowed |
| Claude Code, Edit in worktree | The same as Ask [vendor]; not tested in this project (PRD 6.4 after PR #539) | A request [drivers.md] | The same as Ask [drivers.md] | The same |
| Claude Code, Full auto | Yes | Yes | Yes | As the OS permits (below) |
| Codex, Ask | Yes: the sandbox limits writes only [drivers.md] ("Permissions (#12)", point 6) | Blocked by the sandbox, or a request [drivers.md] | The app sends `networkAccess: false` [code]. That a sandboxed command cannot reach `127.0.0.1` is [not tested]. A command that the user accepts runs with no sandbox [drivers.md] | Not with the sandbox [not tested]; with an accepted command, as the OS permits |
| Codex, Edit in worktree | Yes [drivers.md] | Blocked outside the working directory and the temp folder (`$TMPDIR`), which it can write [drivers.md] | The same as Ask | The same as Ask |
| Codex, Full auto | Yes | Yes | Yes (no sandbox) | As the OS permits |
| Moderator (each CLI) | Codex: a read limit to its folder and the system paths (#422) [drivers.md]; Claude: as Ask | The supervisor denies each request [code] | Codex: no shell tool [code]; Claude: each request denied [code] | No |

The Codex facts of this table come from macOS. The Codex sandbox on Windows (its modes) is [not tested] in this project. On Linux no CLI ran.

What the OS permits to a process of the same account with no sandbox [not tested in this app; OS facts]:

- **Read or change another process's memory.** Windows: usually yes (same account and same integrity level), also for the process of the core. Linux: depends on the kernel setting of `ptrace` (Yama); many distributions refuse it for a process that is not a child, some permit it. macOS: refused for a program with the hardened runtime, also when the user turned on the developer tools access; for a program without the hardened runtime (for example a CLI on a Node from a package manager), the developer tools access decides. A signature alone is not the hardened runtime.
- **Read another process's environment.** Yes on each system for the same account (also a sandboxed Codex command on Linux, which reads the `proc` files [not tested]). This is why section 5.1 rejects a token in a variable.
- **Read the TCP table with the owner of each socket.** Yes on each system for the processes of the same account (section 7.3). On macOS the review probe found the owner of a loopback connection with no admin right, also with the hardened runtime on both sides, in about 5 µs [review probe].

### 4.4 What the app controls and what it does not

The app controls: where the token goes (file, pipe, variable), when it is valid, what the bus accepts, the preset and the sandbox settings that the drivers send, the trust of each repository, and the launch files. The app does not control: the sandbox of each CLI (only its settings), what the OS permits between processes of one account, what a CLI writes to its own folders, the allow rules in the user's own Claude settings, and each command that the user accepts in the approvals tray.

An agent on Full auto, and each command that runs with no sandbox (an accepted command of Codex, a command after "Allow once" or under an "Always allow" rule, a command that an allow rule of the user's Claude settings permits, a hook of a trusted repository), acts with all the rights of the user. It can change the programs and the settings that the other agents start with, and the database of the app. No rule inside the app stops that (section 6.3).

## 5. Options

### 5.1 A: keep the token out of files that another agent can read

| Option | What it protects | What it does not protect | Cost | Risk and CLI support |
| --- | --- | --- | --- | --- |
| A1. Remove the Claude launch file after the start check sees the bus `connected` | P2 shrinks from the life of the process to the start check (usually 0.2 to 1 s, at most the start limit of a slow start; the first `mcp_status` showed `connected` 160 to 390 ms after the start [drivers.md]) | A reader that reads during the start check. P4, P7 | Small: one remove in the Claude driver | The CLI must not read the file again (a reconnect, a later request). [drivers.md]: "The spike did not test if the file can be deleted earlier." The vendor page says that the CLI reconnects and runs a `headersHelper` again at each reconnect [vendor]; it does not say if it reads the file again. Spike S1 |
| A2. Give the file through an inherited pipe (a path such as `/dev/fd/<n>`) | No file at rest. A pipe is empty after the CLI read it | P4. Windows has no such path | Medium: a new descriptor through `process/` on Unix; no Windows form | [not tested]: that the CLI reads a pipe path for `--mcp-config`, and does not read it again. Platform-specific |
| A3. A variable: `${VAR}` in the `url` or `headers` of the Claude entry [vendor]; `bearer_token_env_var` or `env_http_headers` of Codex [vendor] | No file at rest | The environment of a process is readable by the same account on each system (section 4.3), and each command of the agent inherits it. Codex: one app-server for all members, so one variable cannot hold one token for each member | Small for Claude; not possible for Codex with one process | Worse than the file of today. Rejected |
| A4. A helper command that prints the header at each connection (`headersHelper` of Claude Code, `http_headers_helper` of Codex [vendor]) | The token can be made at the connection | The helper is a child of the CLI, as each command of the agent is: the core cannot tell them apart without D1 | Medium: a subcommand of the app binary, a second channel to the core | The helper is a program that the CLI starts, not through `process/`. Rejected |
| A5. A one-use token: valid for one `initialize`, then an MCP session ID binds the client | A token that was used is worthless | A reader that is faster than the CLI. A CLI that sends a new `initialize` after an error loses the bus | Large: the bus goes from stateless to sessions, with expiry (`docs/design.md`, section 5.1 chose stateless for this reason) | [not tested] when each CLI sends a new `initialize`. Rejected |

### 5.2 B: bind the token to the process

| Option | What it protects | What it does not protect | Cost | Risk and CLI support |
| --- | --- | --- | --- | --- |
| B1. A peer check on loopback TCP: the client end of the connection must belong to the process of the bind (section 7) | Use of a token from each other process, on each preset and each system, also a child of the CLI (a command of the agent) | Code that runs inside the bound process (section 6.3). Codex: all Codex members of a route share one app-server process (section 7.7) | Medium: one lookup function for each system in `process/platform*`, a bind step in each driver, a check in the bus | No CLI change: the CLIs keep the HTTP URL [drivers.md]. [not tested]: which process opens each connection of each real CLI (the start, a tool call, a subagent, a helper). Spike S1 and the live checks of section 11.2 |
| B2. A local socket (Unix socket, named pipe) with a peer check, through a stdio proxy (`aichatrooms bus-proxy`, PRD 9) | The same as B1, with a peer check that the OS gives on the socket | The proxy is a child of the CLI, as each command of the agent is. The proxy needs its own secret to prove its member, which then is in its environment or in a file | Large: the proxy subcommand, a second transport, the CLI starts the proxy outside `process/` | Both CLIs accept a stdio server [drivers.md], but the proxy adds a hop and a process that the app does not start. Rejected for v0.2.0 |
| B3. A check that the peer process is in the process tree of the member | Use from another member's tree | A command of the agent is in its own tree; a command of a Codex agent is in the tree of the shared app-server, so the tree of each Codex member is the same | Large: a walk of the tree at each connection | Weaker than B1. Rejected |

### 5.3 C: short-lived tokens

The token is already new at each start of a process (section 3.1, with the #490 exception), and it is revoked at each stop and each replace. A shorter life needs a new configuration in the CLI while it runs: Claude Code reads its MCP configuration only at its start [drivers.md], and a Codex thread gets its configuration at `thread/start` and `thread/resume` only [drivers.md]. A rotation would thus need a new process or a resume for each rotation, and a reader can read each new token as fast as the CLI. Rejected: no gain against a reader that reads all the time.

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
| B1 | No | Yes | Yes | Yes | Spike S1, live checks | M |
| B2 | No | Partly | Yes | Yes | Tested in part | L |
| D2 | Partly | No | Not Full auto | Yes | Beta (Codex) | M |

## 6. Recommendation

### 6.1 The change

The smallest change that keeps the identity out of reach of the other agents on each preset where that is possible:

1. **R1 (B1): bind each token to one process.** The bus serves a request with a valid token only when the OS shows that the client end of its TCP connection belongs to the process of the bind. The bind is the leader or one direct child of it, learned before the start check ends (D3). Fail closed, with no switch. Section 7. **v0.2.0, if the owner accepts it (O1).**
2. **R3: loopback goes around a proxy.** `NO_PROXY` and `no_proxy` of each CLI hold the union of the user's two values plus loopback. Section 8.2. **v0.2.0, together with R1**: without R3, R1 refuses each agent of a user with a local proxy.
3. **R4: the text.** PRD 9 and 12, the README "Known limits" (or the page of the documentation site that replaces it, PR #539), and `docs/drivers.md` say what is true after R1 and R3, with the qualifiers of section 6.3 (section 10). **v0.2.0.**
4. **R5: the live checks as a release condition.** After R1 is built, a real turn of each CLI must show that each bus call passes the check: L1 and one run of the default groups of `live_m5` (section 11.2; O4). **v0.2.0.**
5. **R2 (A1): remove the Claude launch file after the start check.** **Can wait** for a later release (O8). Section 8.1.
6. **The member warning for a refused copy** (section 7.5). **Can wait.**

R1 alone stops the use of a copied token on each preset. R3 closes P13 and keeps R1 from breaking the bus for a user with a local proxy. R2 makes the copy rare for Claude Code; after R1 it protects only file copies of the data directory (a backup, a sync) and a future fault of the check.

### 6.2 What it gives on each preset

The table is for a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command, and for macOS. Section 6.3 gives each case outside it.

| Preset | Read the token of another member | Use it from a process of the agent |
| --- | --- | --- |
| Ask, Edit in worktree (each CLI) | Claude: yes, from the launch file (with R2 later: only during the start check); Codex: no file | Refused (R1) |
| Full auto (each CLI), and each command with no sandbox | The same | Refused (R1), unless the agent runs code inside the bound process or changes what the CLI starts with (6.3) |
| Moderator | The moderator has no repository work and each request is denied: no change | Refused (R1) |

### 6.3 What stays not possible

These limits stay after R1 and R3. The PRD and the README say them (section 10):

1. **Code inside the bound process, or inside the core.** A process of the same account that can read or change the memory of the CLI process of another member, or of the app itself, can act as that member. Windows permits this to the same account by default; Linux permits it when the `ptrace` setting of the kernel permits it; macOS refuses it for a program with the hardened runtime, and for a program without it the developer tools access decides [not tested for each CLI].
2. **A change of what the CLI starts with.** An agent that can run a command with no sandbox, or write outside its worktree, can change the program of a CLI, its settings and plugins in the folders of the user, or the files that the login shell reads. The next start of another agent then runs that code as the bound process. The app cannot tell such a start from a normal start. These agents can do it:
   - each agent on Full auto;
   - an agent whose command the user accepted ("Allow once", "Always allow", each accepted command of Codex);
   - an agent whose command an allow rule in the user's own Claude settings permits;
   - an agent in a repository that the user trusts: the hooks and the `env` of the repository load at the next start of the CLI and run with all the rights of the user, so a write of the agent to the settings files in its own worktree is enough. If the CLI asks before such a write is [not tested];
   - possibly a Codex agent on Edit in worktree through the temp folder, which its sandbox can write: if a CLI loads code or settings from that folder at its start is [not tested].
3. **The database of the app.** The agents of point 2 can write to the database of the app directly. That is not a use of a token, but it has the same effect: a row that no member sent. Each agent that can read the data directory (Full auto, and the Codex sandbox of Ask and Edit in worktree) can read each transcript (PRD 12; not changed by this design).
4. **One Codex process for all Codex members of a route.** R1 binds a Codex token to the shared app-server. A Codex agent that could make the app-server open an MCP connection with a URL of its choice would pass the check for that token. The MCP isolation of PRD 12 keeps each other server off, and the start check sees a server that a configuration file adds before the start. This is a small rest that one app-server for each member would close (not proposed: PRD 2, D11).
5. **A copy of the token stays readable.** Until R2 ships, the Claude launch file holds the token for the life of the process. With R1 the copy cannot be used.
6. **A socket that the CLI gives away.** A process that gets the open bus connection of the CLI process (an inherited or passed socket) can write on it. That needs a fault in the CLI. The review probe showed that an inherited socket shows in both processes [review probe].
7. **Systems not verified.** The Codex sandbox on Windows is not tested. No CLI ran on Linux. The lookup on Linux needs a CLI process that the same user can inspect (section 7.3).

In short, the moderator is a boundary for the bus against the other agents only for agents on Ask and Edit in worktree, in a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command, and not on Windows until it is verified there. On Full auto, and for each command that runs with no sandbox, it is not: such an agent acts with all the rights of the user. The owner approves this text (O5).

## 7. Design of R1: the peer binding

### 7.1 The rule

A request reaches `rmcp` only when all of these are true, in this order. The order keeps the rule of `docs/design.md`, section 5.1: a caller with no valid token learns nothing and makes the server wait for nothing. A request that has not passed the peer check takes no member slot, so a process with a copied token cannot keep the real member at `429`.

1. The path has a live token (as today). Else `404` at once, with no lookup.
2. The pair (connection, bound process) is in the cache of the connection: go to step 6.
3. The token has a bind. When it has none yet, the request waits at most `BIND_WAIT` (new, 2 s) for the bind (section 7.2). Then `404`. A member has at most `MAX_PEER_PENDING` (new, 2) requests in steps 3 to 5 at the same time; one more gets `404` at once. This cap is not the member slot.
4. The bound process is alive with the same start time (`platform::check` gives `Same`). Else `404`.
5. The client end of the connection (the remote address of the accepted socket) belongs to the bound process, or, while the bind learns, to the leader or to one direct child of the leader (section 7.2). Else `404`. On success the pair goes into the cache of the connection.
6. The checks of today: `Host`, no `Origin`, `POST`, then the member slot (`MAX_MEMBER_REQUESTS`).

The cache key is the pair (connection, bound process identity), not the member. So a proof never outlives its bind: a new bind (a new token, the #490 retry, a new app-server after a route change) needs a new lookup. A connection can carry requests of more than one member (the app-server of Codex can use one connection for two threads [not tested]); two members with the same bound process share one cache entry, which is correct because the check is about the process.

### 7.2 The bind

The bus makes a bind slot with each token. The `BusUrl` that `issue` returns carries the slot, so no new parameter goes through the supervisor. The driver binds the slot to a `PeerProcess` (new): the record of one started CLI process.

A `PeerProcess` has:

- the **leader**: the identity that `process/` recorded for the started program (`ChildControl::identity`, new);
- the **learned** identity: empty at first;
- a **sealed** flag: false at first.

Rules:

- **Learn.** While the `PeerProcess` is not sealed, a connection passes step 5 when its owner is the leader, or a direct child of the leader (`platform::is_child_of`, which checks the parent pid and the start time). The first such owner becomes the learned identity, one time. From then, only the learned identity passes.
- **Seal.** The driver seals the `PeerProcess` when the start check of the CLI passed, before `SessionReady` and so before the first turn of that process. When it seals with nothing learned (no connection came), only the leader can pass after the seal.
- **Why this is safe.** A command of an agent exists only in a turn. Before the seal no turn of that CLI process has run, so no command of an agent can be a child of the leader at the time of the learn. A process of another agent is not a child of the leader. After the seal, only one exact process passes. No rule uses a process tree.
- **Why it is needed.** An npm install starts a launcher: on Windows `platform::program_command` maps the npm command script to `node.exe` with the `.js` file [code], and the vendor launcher of Codex starts the native binary as a child when Node cannot replace itself (always on Windows, on Unix with an older Node) [vendor]. Then the MCP client is a child of the leader. A native install connects from the leader itself.
- **Claude Code.** Each CLI process gets its own `PeerProcess`. The driver binds the slot right after `spawner.spawn` returns, before its first `await` (`drivers/claude/driver.rs`, `Session::spawn`), and seals after the `mcp_status` check. The CLI connects after its own start (160 to 390 ms in the spike [drivers.md]), and `BIND_WAIT` covers a slower bind.
- **Codex.** Each app-server process has one `PeerProcess`, shared by each token of that process. The driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`, and seals it after the start check of the first thread on that process. The first thread of a new app-server starts before any turn on that process, so the learn happens before any command exists. Each later token of that app-server binds to the same sealed `PeerProcess`.
- **FakeDriver.** A fake bus that calls `BusServer::call` needs no bind. A fake bus over HTTP runs in the test process, so the fake binds the test process (`PeerProcess::own_process`, only with `cfg(test)` or the feature `test-support`; the call in `drivers/fake.rs` has the same `cfg`, because `fake.rs` is built in each build).
- **A new bind (the #490 retry, P1-2 of the review).** A slot takes a second `PeerProcess` only when the leader of the first one is gone (`platform::check` is not `Same`). Else the bind is refused (`DriverError::Protocol`) and the first stays. The #490 retry passes, because the first process has exited before the second start. Two live processes never share one token.
- A revoke drops the slot with the token. A new start gets a new token and a new slot.

### 7.3 The lookup on each system

One function in `process/platform.rs`, with one form in each system file (AGENTS.md: platform code only there). It answers for a list of candidate processes, so that the learn step can ask for the leader and its direct children in one read:

```rust
/// New (#431). The one process of `candidates` that holds a TCP socket with
/// the local address `client` and the remote address `server`, both IPv4
/// loopback, or `None`. Each candidate is checked with `check` before and
/// after the read of its sockets (on Windows: a process handle is held
/// during the read). An error means "cannot tell": the bus refuses.
pub fn loopback_connection_owner(
    candidates: &[ProcessIdentity],
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<Option<ProcessIdentity>>;
```

| System | Way | Rights | Source |
| --- | --- | --- | --- |
| Linux | Find the socket inode of the connection in `/proc/net/tcp` (local `client`, remote `server`, state established), then look for `socket:[<inode>]` among the links in `/proc/<pid>/fd` of each candidate. No `unsafe` | The same user can read the `fd` links of its own processes only when the process is dumpable. A CLI that makes itself not dumpable (a vendor hardening crate does this on Linux; on vendor `main` only helper programs of Codex call it, not the `codex` program [vendor, read on 30 December 2026]) then fails the check, and the bus refuses each member of that CLI (fail closed). S1 cannot test Linux; a later issue checks each CLI version on Linux | [not tested] in this app |
| macOS | List the descriptors of each candidate (`proc_pidinfo` with `PROC_PIDLISTFDS`), then read each socket descriptor (`proc_pidfdinfo` with `PROC_PIDFDSOCKETINFO`) and compare the local and remote ports and addresses. `unsafe` FFI in `platform/unix.rs` only (`libc` first, which the project already uses) | The same user, no admin right, also with the hardened runtime and with a process that refuses a debugger; the app has no App Sandbox [review probe] | Review probe (a test program, not a real CLI) |
| Windows | `GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_CONNECTIONS` for IPv4, then find the row with the local `client` and the remote `server`, and compare its owner pid with the candidates; hold a handle of each candidate during the read, so that its pid cannot go to a new process. `unsafe` in `platform/windows.rs` only. New `windows-sys` features: `Win32_NetworkManagement_IpHelper`, `Win32_Networking_WinSock` | Each user can read the table. Security software that sends loopback connections through its own process makes that process the owner, and the bus refuses (a later issue records the products that do this) | [not tested] |

The bus binds `127.0.0.1` only (`docs/design.md`, section 5.1), so each peer is IPv4 loopback. A peer that is not IPv4 loopback is refused. The bus holds the accepted socket during the check, so no other socket can take the same address pair in that time; a client that already closed is not found, and the bus refuses it [review].

### 7.4 Cost

One lookup for each new pair of connection and bound process. A CLI keeps its connection open between requests (`IDLE_LIMIT` 30 s), so a busy agent makes few new connections. On macOS one lookup took about 5 µs [review probe]. The Linux form reads one `proc` table and the links of a few processes. The Windows form reads one table of the system. The lookup runs on a blocking thread (`spawn_blocking`) with a time limit (`LOOKUP_LIMIT`, new, 1 s), so it never holds the serve loop. A lookup over the limit counts as "cannot tell" (refuse).

### 7.5 What the user and the log see

- A refused request with a valid token gets `404` with no body, as an unknown token. The caller learns nothing more.
- The bus writes one warning for each token at the first refusal: the member ID and the kind (`not_bound`, `gone`, `other_process`, `unknown`). No token, no address, no pid of another process.
- The bus tells the supervisor (`BusEvent::PeerRefused`, new) with `try_send` on a bounded channel, and drops the event when the channel is full: the bus never waits for the supervisor, as the hub never does.
- **When the refused process is the CLI itself.** If the refusal comes before the seal of the `PeerProcess` (the start connection of a CLI whose connection comes from neither the leader nor a direct child), the start check of the driver fails with `StartCheck::BusConnection`, and the supervisor shows the member error with the cause and a next step (proposed): "The app could not confirm that the bus connection comes from the CLI of this agent. This can happen with a CLI that starts through another program, or with security software that sends local connections through its own process. Install the native build of the CLI, or allow local connections of the app, and start the agent again." The docs page of known limits gets one line with the same text. The same text applies when the first tool call of a running agent is refused after the seal (D9): the supervisor sees the bus tool error in the turn, and the member error names the cause.
- **A member warning for a refused copy** (proposed; can wait): "The bus refused a request with the identity of this agent from a process that is not its CLI." At most one for each token.

### 7.6 Pid reuse

A pid can go to a new process after the bound process exits. Step 4 checks the start time first. The lookup checks each candidate again after the read of its sockets on macOS and Linux, and holds a process handle during the read on Windows, so that the owner that the read found is the bound process and not a new process with the same pid. The window without these steps is small; the steps are cheap.

### 7.7 Codex: one process for each route

R1 binds each Codex token to the app-server that holds its thread. The check then proves "the app-server sent it", not "the thread of this member sent it". This is enough against each agent command, because each command is a child process with its own pid. Section 6.3, point 4, gives the rest.

The Codex factory can run two app-servers at the same time: a new process for a new route while the old one still serves its members (`drivers/codex/factory.rs`, `server`) [code]. Each app-server has its own `PeerProcess`, and the cache key is the bound identity (section 7.1), so a proof of one app-server never counts for the other. When an app-server exits, each Codex member on it starts again with a new token (as today), so no slot keeps the old identity.

The helper process `codex-code-mode-host` runs during a turn [drivers.md]. If it calls the bus itself, R1 refuses it (D9). L1 finds this before a release (section 11.2).

### 7.8 Replace and revoke

No change of the order of `docs/design-m5.md`, section 10.2. The revoke drops the token and its slot at once. The process of the old moderator then gets `404` for each request, as today. The new actor issues a new token, and its driver binds the new process.

### 7.9 External members and the stdio proxy (deferred)

An external member has no process that the app started, so R1 cannot apply. The stdio proxy `aichatrooms bus-proxy` of PRD 9 would be a child of the CLI that the CLI starts after the seal, so R1 refuses it. A later design for either one must give its own binding (for example a local socket with a peer check, option B2) and must not weaken R1 for the members that the app drives.

## 8. Design of R2 and R3

### 8.1 R2: remove the Claude launch file after the start check (can wait)

- When the start check of `docs/design.md`, section 5.4 sees `room` as `connected` and as the only server, the driver removes `mcp.json` from the launch folder. The folder and the instruction file stay until the process exits, as today.
- A failed remove (for example a sharing violation on Windows) logs a warning and does not fail the start. A failed start removes the folder, as today.
- `--mcp-config` keeps the path in the arguments. The path names a file that no longer exists; that holds no secret.
- The window is the whole start check: usually less than 1 s, at most the start limit of a slow start.
- Condition: the CLI does not read the file again after its start. Spike S1 tests one case with no turn: an MCP reconnect (section 11.2, S1 case 3). A compaction and a change of the model need a turn and a login; L1 tests them. R2 is built only when both pass.
- What it still protects after R1: file copies of the data directory while an agent runs (a backup, a sync), and a future fault of the check. It does not change what an agent can do on the bus.

### 8.2 R3: loopback goes around a proxy

- Each driver sets `NO_PROXY` and `no_proxy` in `extra_env`, both to the same value: the union of the user's `NO_PROXY` and `no_proxy` (in this order, with no duplicate entry), plus `127.0.0.1` and `localhost` when they are not in it. On Windows the two names are one variable; the driver sets it one time.
- Reason: a CLI that honours `HTTP_PROXY` for an `http://127.0.0.1` URL sends the token to the proxy (P13). With R1, a local proxy is a process other than the CLI, so the bus refuses it, and the agent has no bus.
- Each command of the agent inherits the variables. The only effect is that a loopback request of a command does not go through a proxy, and a program that reads only one of the two names sees the same list.
- A proxy setting of the system (macOS network settings, Windows Internet options, a PAC file) is not changed by a variable. Spike S1 records what each CLI does with a proxy variable; the system setting is a limit that the docs name [not tested].

## 9. Contract changes

### 9.1 `drivers/mod.rs`

```rust
/// A URL that holds a member token, with its bind slot (#431).
/// `Debug` and `Display` print `<bus url>`. `PartialEq` and `Eq` compare the
/// URL only, so `LaunchConfig` keeps `#[derive(Debug, Clone, PartialEq, Eq)]`.
#[derive(Clone)]
pub struct BusUrl {
    url: String,
    slot: Arc<BusPeer>,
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

/// New (#431): the record of one started CLI process (section 7.2).
#[derive(Debug)]
pub struct PeerProcess { /* leader, OnceLock<ProcessIdentity> learned, AtomicBool sealed */ }

impl PeerProcess {
    /// A process that `process/` started.
    pub fn new(leader: ProcessIdentity) -> Arc<Self>;
    /// Ends the learn step. The driver calls it when the start check passed.
    pub fn seal(&self);
    /// The test process. Tests and the FakeDriver only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn own_process() -> Arc<Self>;
}

/// New (#431): the bind slot of one token.
#[derive(Debug, Default)]
pub struct BusPeer { /* Mutex<Option<Arc<PeerProcess>>>, tokio::sync::Notify */ }

impl BusPeer {
    /// Binds the token to `process`. A slot that holds another process takes
    /// the new one only when the leader of the old one is gone.
    ///
    /// # Errors
    ///
    /// `DriverError::Protocol` when the slot holds another live process.
    pub fn bind(&self, process: Arc<PeerProcess>) -> DriverResult<()>;
    /// The bound process, if any.
    pub fn bound(&self) -> Option<Arc<PeerProcess>>;
    /// Waits at most `limit` for a bind. The bus calls it.
    pub async fn wait_bound(&self, limit: Duration) -> Option<Arc<PeerProcess>>;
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
pub fn loopback_connection_owner(
    candidates: &[ProcessIdentity],
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<Option<ProcessIdentity>>;
```

The learn step builds its candidates with the existing `platform::all_processes` and `platform::is_child_of`.

### 9.3 `bus_mcp/`

```rust
// bus_mcp/server.rs
/// New (#431): the longest wait of a request with a valid token for its bind.
pub const BIND_WAIT: Duration = Duration::from_secs(2);
/// New (#431): the longest time of one peer lookup.
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(1);
/// New (#431): requests of one member in the peer steps at the same time.
pub const MAX_PEER_PENDING: usize = 2;

/// New (#431): the owner check of a connection. Production uses the OS
/// (`process::platform::loopback_connection_owner`); tests give a fake.
pub trait PeerLookup: Send + Sync {
    fn owner(&self, candidates: &[ProcessIdentity], client: SocketAddrV4, server: SocketAddrV4)
        -> std::io::Result<Option<ProcessIdentity>>;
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
// `Entry` keeps `Arc<BusPeer>` next to the hash. `resolve` returns the
// `MemberRef` and the slot. `issue` makes the slot and puts it in the `BusUrl`.
```

`BusEvent::PeerRefused { member: MemberId, reason: PeerRefusal, before_seal: bool }` (new) goes to the supervisor manager through one bounded channel that `state.rs` makes; the bus uses `try_send` only. The supervisor uses it for the member error of section 7.5 (and later for the member warning). No new Tauri command and no new Tauri event: the member error uses the existing `member://changed` path. No migration.

### 9.4 Drivers

- `drivers/claude/driver.rs`: `Session::spawn` makes a `PeerProcess` from `child.control.identity()` and binds `cfg.bus_url.peer()` to it before its first `await`. The driver seals it after the `mcp_status` check passed. The #490 retry makes a new `PeerProcess` for the second process; the bind passes because the first leader is gone.
- `drivers/codex/`: the server keeps one `PeerProcess` for its app-server; the driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`, and seals it after the start check of the first thread.
- Both: `NO_PROXY` and `no_proxy` in `extra_env` (R3), with one shared helper in `drivers/mod.rs` (new: `fn loopback_no_proxy(env: &AgentEnv) -> Vec<(String, String)>`; one entry on Windows, two elsewhere).
- `drivers/fake.rs`: binds `PeerProcess::own_process()` at `start` and `resume`, with the same `cfg` as that function.

### 9.5 Rules that change

| Document | Rule | Change |
| --- | --- | --- |
| `docs/design.md`, section 5.1 | "The boundary is loopback and the member token." | The boundary is loopback, the member token and the process of the bind |
| `docs/design.md`, section 5.1 | "this is safe only because no step before the `404` waits" | A request with a valid token can wait at most `BIND_WAIT` for its bind, at most `MAX_PEER_PENDING` for each member. A request with no valid token still waits for nothing |
| `docs/design.md`, section 5.1 | The order of the checks | The peer check comes after the token check and before `Host`, `Origin`, the method and the member slot |
| `docs/design.md`, section 5.1 | "The supervisor calls `issue` before each `start` and each `resume`, so each process start has a new token." | Add the #490 exception and the rebind rule of section 7.2 |
| `docs/design.md`, section 5.4 | The Claude launch file is removed when the process exits | Only when R2 ships: after the start check, and the folder when the process exits |
| PRD 9, PRD 12 | Section 10 | Proposed text |

## 10. PRD and README text (proposed, not applied)

The owner approves this text (O5). Each claim in it is no wider than section 6.3.

### 10.1 PRD 9, "Requirements"

Add after the first point:

> - (v0.2.0, #431) A token is usable only by one process: the CLI process that opens the bus connection of the member. That is the program that the app started, or one direct child of it that connected before the start check ended (a CLI that starts through a launcher). For Codex it is the app-server that holds the thread. The bus serves a request only when the OS shows that the client end of its loopback connection belongs to that process, and refuses it with `404` when it cannot tell. No setting turns this check off. A second process of a CLI that calls the bus for the same member is refused. `docs/design-agent-identity.md` gives the rule.

Change the paragraph of `aichatrooms bus-proxy`: add "Such a proxy is a child of the CLI, so the check of the bus refuses it. It needs its own binding before it can be built."

### 10.2 PRD 12, replace "The member token is not private between agents"

> - **The bus identity of an agent** (issue #431). Each agent runs as the OS user of the app. The token of a member is usable only by the CLI process that the app started for that member (PRD 9). A copy of the token in another process, also in a command of an agent, gives no access. A copy can still be read: the Claude launch file holds the token while the process runs; a Codex token is in no file of the app. What stays:
>   - A program of the same OS user that can read or change the memory of the CLI process of another member, or of the app, can act as that member. Windows permits this by default; Linux when the `ptrace` setting permits it; macOS refuses it for a program with the hardened runtime.
>   - An agent that can run a command with no sandbox can change the programs and the settings that the other agents start with, and the database of the app. That is each agent on Full auto, a command that the user accepted ("Allow once", "Always allow", each accepted command of Codex), a command that an allow rule in the user's own Claude settings permits, and an agent in a repository that the user trusts (its hooks load at the next start).
>   - All Codex members of a route share one app-server process, so the check proves the process, not the thread.
>   - An agent that can read the data directory can still read each transcript.
>
>   So the moderator is a boundary for the bus against the other agents only for agents on Ask and Edit in worktree, in a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command. The Codex sandbox on Windows and each CLI on Linux are not verified.

In "The gate (M5)", change "and with the token of the moderator an agent could decide its own messages" to "and an agent that acts with all the rights of the user could act as the moderator (see "The bus identity of an agent" above)".

### 10.3 README "Known limits" (or the page "Known limits and troubleshooting" of the documentation site, PR #539)

Replace the point about the bus identity with:

> - The bus identity of an agent works only from the program that the app started for that agent. The moderator is a boundary between agents only for agents on Ask or Edit in worktree, in a repository that you did not trust, and with no allow rule in your Claude settings that permits a command. An agent on Full auto, a command that you allowed to run with no sandbox, or the hooks of a repository that you trust act with all the rights of your user account: they can change the programs and settings that the other agents start with, and so act as another agent, also as the moderator. All Codex agents share one Codex program. On Windows, each program of your account can also read the memory of another program of your account. This is not verified on Linux, or for the Codex sandbox on Windows (issue #431).
> - If an agent does not start with the error "The app could not confirm that the bus connection comes from the CLI of this agent", install the native build of the CLI, or allow local connections of the app in your security software.

### 10.4 `docs/drivers.md`

A new section "The bus identity (#431)" with the result of spike S1 and of L1. The "Never log" row of the Claude MCP configuration file changes only when R2 ships.

## 11. Test plan

### 11.1 Unit and integration tests (no real CLI)

Bus (`bus_mcp/server.rs` tests, with a fake `PeerLookup`):

- A bound token from the bound process: the tool runs.
- A bound token from another process: `404`, no tool runs, the hub gets no command, the member slot is not taken, one warning, one `PeerRefused`.
- A token with no bind: the request waits, and a bind in `BIND_WAIT` lets it run; no bind gives `404` after `BIND_WAIT` (tokio time).
- `MAX_PEER_PENDING` + 1 requests of one member in the peer steps: the last gets `404` at once; the member slots stay free for proven connections.
- An unknown token: `404` at once, with no wait and no lookup.
- A lookup error and a lookup over `LOOKUP_LIMIT`: `404` (fail closed).
- A bound process that is gone or reused (start time differs): `404`.
- The learn step: before the seal, a connection of the leader or of a direct child passes and is learned; a connection of another process does not; after the learn, only the learned identity passes; after the seal with nothing learned, only the leader passes.
- The cache: one lookup for each pair of connection and bound identity; a new bind on the same connection needs a new lookup; two app-servers (two `PeerProcess`) never share a proof.
- A revoke, then a request on an open connection that was proven: `404`.
- `bind` of a second process while the first leader is alive: refused, and the first holds; after the first leader is gone: accepted.
- The warning comes one time for each token. A full event channel drops `PeerRefused` and the request still gets its answer at once.
- The property test of the bus connections (`docs/design.md`, section 5.1) keeps its rules with the peer check on.

Platform (`process/platform/*` tests, CI on macOS, Linux and Windows):

- The test process opens a loopback connection: `loopback_connection_owner` finds its own identity.
- `None` for a wrong port, a wrong remote address, a dead identity and a reused pid (start time differs).
- A child process (a test helper of `test-support`) opens the connection: the parent is not the owner, the child is.

Drivers (fake CLIs, as in `tests/claude_driver.rs` and `tests/codex_driver.rs`):

- Claude: the slot is bound to the identity of the started child before the first control request, and sealed after the start check.
- Claude, #490: a fake CLI that refuses `--thinking-display` and exits. The second start binds a new `PeerProcess`; the bind is accepted, the agent starts, and the slot holds the second leader.
- Codex: each slot is bound to the app-server `PeerProcess` before the `thread/start` line is written (order test on the fake server); the seal comes after the first start check.
- R3: `extra_env` holds `NO_PROXY` and `no_proxy` with the same value: the union of the user's two values and the two loopback names, each one time; one variable on Windows.

Architecture (`tests/architecture.rs`):

- `BusPeer::bind` is called only in `drivers/claude/`, `drivers/codex/` and `drivers/fake.rs`.
- `loopback_connection_owner` has `unsafe` only in `process/platform/`.

Scenario (`tests/m5_scenario.rs`, owned by issue 4): the bus starts with `start_with_lookup` and a fake lookup that names the owner of each connection. The token of the moderator is bound to a `PeerProcess` of another identity (not the test process). A request with the moderator token from the test process gets `404`, and the gate item stays undecided. With the owner set to the bound identity, the same request decides the item. So the test fails if the check is missing.

### 11.2 Spike and live checks (the owner approves each run)

**S1: the bus connection of each CLI (no turn, no login).** Issue 1. A live test file `live_identity.rs` (new). It starts the real CLI through `process/` with a throwaway home folder, cache folder, `CLAUDE_CONFIG_DIR` and `CODEX_HOME` for each case (with no login a Claude process still answers control requests, and a Codex thread starts and serves `mcpServer/tool/call` [drivers.md]), and a real bus with the peer check in record mode (the test records the owner of each connection and refuses nothing). It spends no turn. Cases:

1. The owner of each start connection is the leader or a direct child of it (Claude Code, Codex), and which one.
2. Codex: one `mcpServer/tool/call` of `members` with no turn: the owner of that connection.
3. Claude: remove `mcp.json` after `mcp_status` shows `connected`, then make the CLI connect again (the control request `mcp_reconnect` when the CLI has it, else a bus that refuses one request). Record if it connects with no file.
4. After each case, search the throwaway folders for the token text. Record only "found" or "not found" and the kind of file.
5. With `HTTP_PROXY` and `http_proxy` set to a local test listener and no `NO_PROXY`: record if the CLI sends the bus request to the listener. Then the same with the R3 value.
6. An npm install of each CLI, when the owner gives one (`AICHATROOMS_LIVE_NPM_CLAUDE`, `AICHATROOMS_LIVE_NPM_CODEX`): cases 1 and 2 again.

The macOS run uses the lookup of issue 2 when it is merged, else `lsof` with no admin right (only "leader", "child" or "other" goes to the result). The Windows run (cases 1, 2, 4, 5 and 6) uses the lookup of issue 2 only. No Linux run.

The result can stop the build cheaply: if case 1 or 2 shows an owner that is neither the leader nor a direct child, R1 as designed cannot ship for that CLI, and the owner decides before any product issue starts.

**L1: the tool calls of a real turn (about 4 real turns).** After issue 4 merges. A room with one Claude agent and one Codex agent on Edit in worktree, and the real moderators of `live_m5`:

1. The Claude agent calls `members` (1 turn).
2. The Claude agent starts a subagent that calls `members` (1 turn).
3. The Codex agent calls `members` (1 turn).
4. A compaction of the Claude agent, then one more bus call (1 turn; also the second condition of R2).

Pass: each bus call passes the check (no `PeerRefused`), and the result names the owner of each connection (leader or learned child).

**L2: one run of the default groups of `live_m5`** after issue 4 merges (`allow`, `refuse`, `replace`, `export`: 14 planned real turns, cap 16). Pass: as today, with no `PeerRefused`.

**Release condition (O4).** L1 and L2 pass on macOS before the release PR of v0.2.0 into `main`. Cost: about 4 + 14 real turns (cap 4 + 16). On Windows the owner checks one Claude agent and one Codex agent by hand at the install step of the release (each agent answers in a room), and the result goes to `docs/windows.md`.

No live check tries to take an identity. The refusal path is proven by the unit tests with a fake lookup and by the platform tests.

## 12. Windows and Linux

- **Windows:** the lookup uses `GetExtendedTcpTable` with a handle of each candidate (section 7.3). Memory of another process of the same account is readable by default, also of the app, so limit 6.3 point 1 is wider there, and the README says so. A CLI from npm starts as `node.exe` with a script (`docs/windows.md`, "The environment and the CLI discovery"; `platform::program_command`) [code]. For Codex the native program is then a child of `node.exe` [vendor], and the learn step of section 7.2 binds it. S1 case 6 on Windows checks this. Security software can send loopback connections through its own process; then the bus refuses, and the member error of section 7.5 tells the user. A later issue records such products. `docs/windows.md`, "Not verified on Windows", gets two lines: "The owner of the bus connection of each CLI, also with an npm install (S1 of #431)" and "The Codex sandbox and the bus identity (#431)".
- **Linux:** the lookup reads `/proc` (no `unsafe`), and needs a CLI process that the same user can inspect (dumpable). The `ptrace` setting of the distribution decides limit 6.3 point 1. An AppImage changes nothing: the lookup reads the sockets of the CLI process, which the core starts through `process/`. A later issue checks each CLI version on Linux. `docs/design-m4.md`, section 11.5, "Not verified on Linux", gets one line for S1.
- **macOS:** the lookup reads the descriptors of the candidates with `libproc` calls. The review probe showed that this works for a test program with the hardened runtime and with a refused debugger [review probe]. S1 confirms it for the real CLIs.

## 13. Decisions for the owner

Each decision can be answered with yes or no.

| # | Question | Recommendation | With no answer |
| --- | --- | --- | --- |
| O1 | Build R1 for v0.2.0: a token works only from the CLI process that the app started for that member, and the bus refuses when it cannot tell? | Yes, after S1 passed | Only S1 (issue 1) runs. No product issue of #431 starts, and v0.2.0 ships with the limit of today |
| O2 | Run spike S1 on macOS now (no turn, no login, throwaway folders), and on Windows at your machine when you can? | Yes | Nothing of #431 is built |
| O3 | For a CLI that starts through a launcher (an npm install), bind the one direct child that connects before the start check ends, and refuse each other case with a clear error that names the cause? | Yes | Built as written |
| O4 | Make L1 (about 4 real turns) and one run of the default groups of `live_m5` (14 planned, cap 16) on macOS a condition of the v0.2.0 release, after R1 is built? | Yes | The release waits for the two runs |
| O5 | Accept the qualified text of section 10 for the PRD and the README (the moderator is a boundary only on Ask and Edit in worktree, in a repository that you did not trust, with no allow rule in your Claude settings that permits a command; not verified on Linux or for the Codex sandbox on Windows)? | Yes | Section 10 is applied as written |
| O6 | No setting, switch or variable turns R1 off? | Yes | No switch is built |
| O7 | Set `NO_PROXY` and `no_proxy` of each agent to the union of your two values plus `127.0.0.1` and `localhost` (the commands of the agent see it too)? | Yes | Built as written, together with R1 |
| O8 | Let R2 (remove the Claude launch file after the start) wait for a release after v0.2.0? It adds little after R1: it keeps the token out of backups and syncs of the data folder | Yes, let it wait | R2 waits |

Considered and not asked: the options of O3 that are not recommended.

| Launcher option | Cost | What stays open | What the user sees |
| --- | --- | --- | --- |
| (a) The app finds the real program in the npm package and starts it directly | Medium: provider-specific knowledge of the package layout in `drivers/` or `providers.json`, for each CLI and each system; the variables that the launcher sets are lost | A new package layout breaks the start until the app follows; the app runs a program that the user did not name | The agent works; after a CLI update it can fail to start with a "CLI not found" error |
| (b) Bind the one direct child that connects before the start check ends (recommended) | Medium: the learn step and the seal (section 7.2) | A launcher that starts the real program as a grandchild, or that starts it again later, is refused | The agent works; a refused case shows the error of section 7.5 |
| (c) Refuse each launcher install with a clear error | Small | Each npm install of Codex on Windows, and on Unix with an older Node, does not work | The agent does not start; the error names the cause and says to install the native build |

## 14. Not verified

Each item is [not tested] in this project. The issues name the test or the spike that closes it.

- Which process opens each bus connection of each real CLI: the start (S1), a Codex tool call with no turn (S1), a tool call in a turn, a Claude subagent, the Codex helper `codex-code-mode-host` (L1).
- The same with an npm install, and on Windows (S1 case 6, owner step).
- Claude Code does not read the MCP configuration file again after its start: at a reconnect (S1), at a compaction (L1).
- A CLI writes the bus URL to a file of its own folders (S1 case 4).
- A CLI sends a loopback request through a proxy of `HTTP_PROXY` (S1 case 5). A proxy setting of the system is not tested.
- The lookup on Linux and on Windows (CI tests the test process only), and with a CLI that makes itself not dumpable on Linux.
- Security software on Windows that sends loopback connections through its own process.
- A sandboxed Codex command (`networkAccess: false`) cannot open a TCP connection to `127.0.0.1`. R1 does not depend on it.
- Claude Code on Edit in worktree asks before a read outside the working directory, and before a write to the settings files of its own worktree. R1 does not depend on it; the boundary text of section 10 does not claim it.
- A CLI loads code or settings from the temp folder at its start.
- The Codex sandbox on Windows.
- The memory rules of each OS for each CLI (section 4.3).
- One connection of the Codex app-server can carry requests of two threads (section 7.1). The cache key covers both cases.

## 15. Issues

`docs/design-agent-identity-issues.md` has the issues, with the files that each one owns. The order: S1 first (no product code, no turn), then the platform lookup and the bind slot, then the bus check with the drivers and R3, then the text, then the live checks of the release. R2 and the member warning are marked "can wait".
