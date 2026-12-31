# Engineering design: a private bus identity for each agent (#431)

This document fixes the contracts for issue #431: the bus identity of an agent (its member token) must be out of reach of the other agents, on each permission preset where that is possible. It adds to `docs/design.md` (section 5, the bus) and to the designs of M2 to M5 and of the agent view. They stay valid where this document does not change them. Section 9 names each contract that this document changes.

**The decisions are made.** The owner answered O1 to O9 on 30 December 2026, each one as recommended (section 13). R1 ships in v0.2.0 on macOS only (O9 no): Windows and Linux keep the behaviour and the limit text of v0.1.0. R2 waits until after v0.2.0 (O8). Spike S1 came first (no turn; its turn group S1-T 3 real turns), because its result could stop the build before any product code (section 15). **S1 and S1-T passed on macOS on 30 December 2026** for claude 2.1.358 and codex-cli 0.177.4 (native programs), and S1 case 6 passed for the npm packages of claude 2.1.358 and codex-cli 0.180.0: each connection of each CLI process had one owner, the leader (`docs/drivers.md`, "The bus identity (#431)"). So R1 is built for v0.2.0 on macOS (O1 yes, O9 no). The learn step of a direct child (O3) did not run with a real CLI (section 11.2, "The result of S1"). The member warning of the class "other" can wait (section 6.1). **The live checks of the release (O4) passed on macOS on 30 December 2026:** L1 with the recording wrapper, L1 with the product launch, and L2 (`docs/drivers.md`, "The runs of 30 December 2026", which also lists what they do not prove). PR #620 (issue #564) applied the text of section 10.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (`docs/design-agent-identity-issues.md`).
- Each answer with the mark "(proposed)" is a recommendation of this design. The owner may change it. Build it as written, and tell the owner before you change it.
- The code facts were checked against `develop` at commit `df8418c`. A name that does not exist yet has the mark "new".
- Each statement about the present state has a source: **[code]** (read in the code at `df8418c`), **[drivers.md]** (a tested answer in `docs/drivers.md`), **[vendor]** (the current vendor documentation or source, read on 29 and 30 December 2026), **[review probe]** (the probe of the security review of PR #548 on macOS, with no real CLI), or **[not tested]**.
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
| D6 | The launch file of Claude Code | After v0.2.0 (R2, section 8.1; owner decision O8) | After R1, a copied token cannot be used. R2 keeps the token out of file copies (backups, sync) and is a second layer only |
| D7 | Token in a variable, a helper command, a pipe or a one-use exchange | Not in this design (section 5.1) | Each one keeps the token readable or adds a CLI dependency, and D1 makes them unnecessary |
| D8 | A separate OS account or a sandbox of the app for each agent | Not in v0.2.0 (section 5.4) | Each needs admin rights or a login of each CLI for each account, or limits that the CLIs do not give for each preset |
| D9 | A second CLI process that calls the bus for the same member (a helper process, a subagent in its own process) | Refused by design. Before the seal the start check fails with a clear error; after the seal the tool call fails in the turn, and the member gets one warning with a next step (section 7.5) | One token, one process. S1 and its turn group find such a CLI feature before any product code (section 11.2) |
| D10 | What the user sees | A refusal never changes the state of a member directly, also of the moderator. A member error comes only from a check of the driver (a start check, or the check of a Claude `system/init`); when the bus refused a connection that can be the CLI's own, that error names the cause and the next step. One warning in the log for each token. In v0.2.0, one member warning with a next step for a refusal after the seal of the classes "in the tree" and "unknown"; the warning of the class "other" can wait (section 7.5) | The user must be able to repair a refused start and see a refused call. A copy of a token in another process must not be able to change the state of a member directly. A holder of a token can still fill the waiting places, so that a start or a new connection of the real CLI fails (section 7.1): that is availability, which is not a goal of R1 (section 1) |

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

1. **R1 (B1): bind each token to one process.** The bus serves a request with a valid token only when the OS shows that the client end of its TCP connection belongs to the process of the bind. The bind is the leader or one direct child of it, learned before the start check ends (D3). Fail closed, with no switch. Section 7. **v0.2.0 on macOS only (O1 yes, O9 no).**
2. **R3: loopback goes around a proxy.** `NO_PROXY` and `no_proxy` of each CLI hold the union of the user's two values plus loopback. Section 8.2. **v0.2.0, together with R1**: without R3, R1 refuses each agent of a user with a local proxy.
3. **R4: the text.** PRD 9 and 12, the README "Known limits" (or the page of the documentation site that replaces it, PR #539), and `docs/drivers.md` say what is true after R1 and R3, with the qualifiers of section 6.3 (section 10). **v0.2.0.**
4. **R5: the live checks as a release condition.** After R1 is built, a real turn of each CLI must show that each bus call passes the check: L1 and one run of the default groups of `live_m5` (section 11.2; O4). **v0.2.0.**
5. **R2 (A1): remove the Claude launch file after the start check.** **After v0.2.0** (O8 yes). Section 8.1.
6. **The member warning for a refused request** (section 7.5). The classes "in the tree" and "unknown": **v0.2.0, with R1** (issue 8). The class "other": **can wait** (issue 8b).

R1 alone stops the use of a copied token on each preset. R3 closes P13 and keeps R1 from breaking the bus for a user with a local proxy. R2 makes the copy rare for Claude Code; after R1 it protects only file copies of the data directory (a backup, a sync) and a future fault of the check.

### 6.2 What it gives on each preset

The table is for a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command, and for macOS. For Codex on Edit in worktree it is not verified: the sandbox can write the temp folder (6.3, point 2). Section 6.3 gives each case outside it.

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
7. **Windows and Linux.** R1 is not in v0.2.0 there (O9 no), so the limit of v0.1.0 stays: an agent that can read the data directory can act as another member. For a later release: the Codex sandbox on Windows is not tested, no CLI ran on Linux, and the lookup on Linux needs a CLI process that the same user can inspect (section 7.3).

In short, the moderator is a boundary for the bus against the other agents only for agents on Ask and Edit in worktree, in a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command, and on macOS. It is not verified for a Codex agent on Edit in worktree (the temp folder). On Windows and Linux, R1 is not in v0.2.0 (O9), and the limit of v0.1.0 stays. On Full auto, and for each command that runs with no sandbox, it is not a boundary: such an agent acts with all the rights of the user. The owner approved this text (O5).

## 7. Design of R1: the peer binding

### 7.1 The rule

**The bound process.** Before the learn step of section 7.2 has an owner, the bound process is the leader, and while the `PeerProcess` is not sealed a direct child of the leader can also pass (and becomes the learned identity). After the learn, the bound process is the learned identity. After a seal with nothing learned, it is the leader. "Bound identity" below means this one process.

A request reaches `rmcp` only when all of these are true, in this order. The order keeps the rule of `docs/design.md`, section 5.1: a caller with no valid token learns nothing and makes the server wait for nothing. A request that has not passed the peer check takes no member slot.

1. The path has a live token (as today). Else `404` at once, with no lookup.
2. The pair (connection, bound identity) is in the cache of the connection: go to step 6.
3. The request gets a place in the peer steps of its member. A member has at most `MAX_PEER_PENDING` (new, 4) requests in steps 3 to 5 at the same time. A request with no free place waits for one. Then, when the token has no bind yet, the request waits for the bind (section 7.2). The wait for a place and the wait for the bind together end at `BIND_WAIT` (new, 2 s) from the start of step 3. Then `404`. This cap is not the member slot.
4. The bound process is alive with the same start time (`platform::check` gives `Same`). Else `404`.
5. The client end of the connection (the remote address of the accepted socket) belongs to the bound identity, or, while the `PeerProcess` learns, to the leader or to one direct child of the leader (section 7.2). Else `404`. On success the pair goes into the cache of the connection. The lookup runs on a blocking thread, at most `LOOKUP_LIMIT`, and changes nothing. The learn step runs after it, outside that thread, only when the request is still in its limit, its token is live and the slot still holds the process of the check (review of PR #597, P3-1). A lookup that passed its limit thus learns nothing, also when its thread ends later. A refusal where no candidate holds the socket needs one more lookup for its class (section 7.5: the read of each process for the first one of a phase, the tree of the member for each later one), with the same limit.
6. The checks of today: `Host`, no `Origin`, `POST`, then the member slot (`MAX_MEMBER_REQUESTS`).

**What a copied token can do to the member.** It cannot get a request through. After the bind, its lookup ends in microseconds with `404` and its connection closes, so it holds a place only for that time. It can still delay or stop the member: with many parallel connections it can keep the places full, so that a new connection of the real CLI waits up to `BIND_WAIT` and then gets `404`. At a start, the start check then fails; after the seal, a tool call fails, and the member gets the warning of the class "unknown" (section 7.5). The refusals of the copy itself come first, with the class "other", but they do not use up the report of the class "unknown": the bus reports each class one time (section 7.5). A restart of the member gives a new token, which the copy does not have. Availability against a holder of a token is not a goal (section 1); the refusal is safe (fail closed). S1 records the largest number of parallel new connections of each CLI at its start, and issue 4 sets `MAX_PEER_PENDING` above it.

The cache key is the pair (connection, bound process identity), not the member. So a proof never outlives its bind: a new bind (a new token, the #490 retry, a new app-server after a route change) needs a new lookup. A connection can carry requests of more than one member (the app-server of Codex can use one connection for two threads [not tested]); two members with the same bound process share one cache entry, which is correct because the check is about the process.

### 7.2 The bind

The bus makes a bind slot with each token. The `BusUrl` that `issue` returns carries the slot, so no new parameter goes through the supervisor. The driver binds the slot to a `PeerProcess` (new): the record of one started CLI process.

A `PeerProcess` has:

- the **leader**: the identity that `process/` recorded for the started program (`ChildControl::identity`, new);
- the **learned** identity: empty at first;
- a **sealed** flag: false at first.

Rules:

- **Learn.** While the `PeerProcess` is not sealed, a connection passes step 5 when its owner is the leader, or a direct child of the leader (`platform::is_child_of`, which checks the parent pid and the start time). The first such owner becomes the learned identity, one time. From then, only the learned identity passes.
- **One atomic state.** The learned identity and the seal are one state behind one lock (not two separate fields). The learn sets an identity only while the state is not sealed, in the same step that reads the seal. A connection passes only when the learned identity after that step is its own owner. So of two connections with different owners that learn at the same time, exactly one passes.
- **Seal.** The driver seals the `PeerProcess` when the start check of the CLI passed, before `SessionReady` and so before the first turn of that process. When it seals with nothing learned (no connection came), only the leader can pass after the seal.
- **Why this is safe, and its limits.** A command of an agent exists only in a turn. Before the seal no turn of that CLI process has run, so no command of an agent can be a child of the leader at the time of the learn. After the seal, only one exact process passes. No rule uses a process tree. Two limits:
  - Before the seal, the CLI itself can start children that are not agent commands: the hooks of the user settings (on each preset), the hooks and the `env` of a trusted repository, and helper programs of the CLI. If such a child connects to the bus first, it becomes the learned identity, and the CLI's own connection is then refused: the start fails (fail closed). Only a change of what the CLI starts with could make such a child useful to an agent, and that is already limit 6.3 point 2.
  - On macOS and Linux the parent of a process is fixed when the process starts, so a process of another agent cannot become a child of this leader. On Windows a process of the same account with enough access to the leader can start a process with the leader as its parent. That needs the same access as limit 6.3 point 1, so it adds no new limit.
- **Why it is needed.** An npm install starts a launcher: on Windows `platform::program_command` maps the npm command script to `node.exe` with the `.js` file [code], and the vendor launcher of Codex starts the native binary as a child when Node cannot replace itself (always on Windows, on Unix with an older Node) [vendor]. Then the MCP client is a child of the leader. A native install connects from the leader itself.
- **Claude Code.** Each CLI process gets its own `PeerProcess`. The driver binds the slot right after `spawner.spawn` returns, before its first `await` (`drivers/claude/driver.rs`, `Session::spawn`), and seals after the `mcp_status` check. The CLI connects after its own start (160 to 390 ms in the spike [drivers.md]), and `BIND_WAIT` covers a slower bind.
- **Codex.** Each app-server process has one `PeerProcess`, shared by each token of that process. The driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`, and seals it at the first start check that passes on that process; a later start check changes nothing. The first thread of a new app-server starts before any turn on that process, so the learn happens before any command exists. A thread whose start check fails does not seal. Each later token of that app-server binds to the same sealed `PeerProcess`.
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

When more than one candidate holds the socket (an inherited descriptor), the answer is "cannot tell", and the bus refuses. The bus binds `127.0.0.1` only (`docs/design.md`, section 5.1), so each peer is IPv4 loopback. A peer that is not IPv4 loopback is refused. The bus holds the accepted socket during the check, so no other socket can take the same address pair in that time; a client that already closed is not found, and the bus refuses it [review].

The build of #561 on macOS:

- One public function in `process/platform.rs` removes duplicate candidates, checks each candidate with `check` before and after its read, and counts the holders. Each system file gives `PEER_CHECK_ON` and a private read of one process. This split is not a contract: issue 9 can change it for the Windows form.
- A socket of the IPv6 family that connected to `::ffff:127.0.0.1` is an IPv4 connection for the system, and the bus sees an IPv4 peer, so it matches. A connection that the system reports as IPv6 never matches. Only a TCP socket counts: a connected UDP socket with the same address pair never matches.
- A `client` or a `server` that is not IPv4 loopback gives `ErrorKind::InvalidInput`.
- A candidate that does not pass `check` before or after its read is skipped, and the other candidates decide (spike S1). On macOS the system gives no facts of a process of another user: `all_processes` does not list it, `check` gives `Gone`, and the lookup skips it. When the read of a candidate fails and the candidate still passes `check`, the answer is an error.

### 7.4 Cost

One lookup for each new pair of connection and bound process. A CLI keeps its connection open between requests (`IDLE_LIMIT` 30 s), so a busy agent makes few new connections. On macOS: the review probe of this design (a test program with one candidate) took about 5 µs for one lookup [review probe]; the product lookup of #561 took 5 to 11 µs with 2 candidates and about 65 µs with 65 candidates (debug build, the test `the_time_of_one_lookup`). Each socket descriptor of a candidate costs about 1 µs. The Linux form reads one `proc` table and the links of a few processes. The Windows form reads one table of the system. The lookup runs on a blocking thread (`spawn_blocking`) with a time limit (`LOOKUP_LIMIT`, new, 1 s), so it never holds the serve loop. A lookup over the limit counts as "cannot tell" (refuse).

### 7.5 What the user and the log see

- A refused request with a valid token gets `404` with no body, as an unknown token. The caller learns nothing more.
- The bus reports only the first refusal of each token, bound record, phase (before the seal, after the seal) and class: one warning (the member ID, the kind `not_bound`, `gone`, `other_process` or `unknown`, the class and the phase) and one `PeerRefused`. So it sends at most three reports for each token, record and phase, one for each class. No token, no address, no pid of another process. Each later refusal of the same token, record, phase and class still gets `404`, but it writes only a debug line and sends no event (review of PR #597, P2-1, and review round 2, P1-1). A report of one class never hides the first report of another class: a copy of the token that the bus refuses first (class "other") does not hide a later refusal of the CLI itself (class "in the tree" or "unknown"). A new bind (the #490 retry) is a new record, with its own reports. A refusal of a record that the slot no longer holds (a late answer for the old process after a new bind) is not reported.
- The bus classifies the owner of a refused connection, only for the messages below, never for access (`RefusedOwner`). A refusal at the wait for a place or for the bind, of a process that is gone, or of a lookup error has its class with no more read. When no candidate holds the socket:
  - the first such refusal of each token, record and phase reads each process that the app can read (`platform::all_processes`) and looks up the owner among them, for the class;
  - each later one looks up the owner only among the leader, the bound identity and their descendants that are not candidates: it reads the children of each process of that tree (at most `MAX_TREE_PROCESSES`, 256), not each process of the system. An owner there is "in the tree" (the report of that class and the mark); a lookup error or the time limit is "unknown"; no owner there gives no class, no report and no mark. After the report "in the tree" of the phase the bus does not look in the tree again: that lookup can change nothing;
  - the cost of a refused request thus stays bounded, also for a loop of requests with a copy of a token: one lookup of the candidates, at most one lookup of the tree of the member, and, while the record learns (before the first learn and before the seal), one read of the process table for the candidates (`read_owner`). Requests in the learn phase are bounded too: at most `MAX_PEER_PENDING` (4) of one token are in the peer steps at a time, each with at most `BIND_WAIT` for the place and the bind and `LOOKUP_LIMIT` for each lookup, and the phase ends at the seal, at the end of the start check. The read of each process for the class comes once for each token, record and phase.

  The classes:
  - **in the tree** (`InTree`): the lookup found the owner, and it is the bound identity, a descendant of it, or a descendant of the leader. That is a process of the member's own CLI or of its commands. The copy of another agent cannot be in this class (on Windows only with the access of limit 6.3 point 1);
  - **unknown** (`Unknown`): no lookup result: the wait for a place or for the bind ended, the lookup failed or passed `LOOKUP_LIMIT`, or more than one process holds the socket. That can be the CLI itself. A holder of a copy that fills the waiting places can also cause this class (the availability case below);
  - **other** (`Other`): the lookup found an owner outside the tree. That is a copy in another process.
- The bus tells the supervisor (`BusEvent::PeerRefused`, new) with `try_send` on a bounded channel, and drops the event when the channel is full: the bus never waits for the supervisor, as the hub never does. For a refusal of the class "in the tree" or "unknown", the bus also marks the bind slot of the token (`BusPeer::mark_refused`, new). A refusal of the class "other" does not mark it. A refusal with no class (no process of the tree holds the socket, above) does not mark it. The bus marks the slot only while the slot still holds the process of the check, so a late refusal of the old process after a new bind (the #490 retry) does not mark the slot of the new process (review of PR #597, P3-1). A new bind clears the mark.
- **A refusal never changes the state of a member directly, also of the moderator.** No `PeerRefused` changes the state of a member. A copy of a token in another process cannot change the connection of the CLI itself, so it cannot make the CLI report a failure. The one indirect effect: a holder of a token can fill the waiting places, so that a new connection of the real CLI is refused (section 7.1). That is availability, which is not a goal of R1 (section 1). A restart of the member gives a new token.
- **The member error comes only from a check of the driver:** a start check, or the check of each Claude `system/init` (it finds the bus missing). When such a check reports the bus as lost and the slot has the mark, the driver puts the cause in the message of the error (proposed): "The app could not confirm that the bus connection comes from the CLI of this agent. This can happen with a CLI that starts through another program, with security software that sends local connections through its own process, or with a proxy setting of the system. Install the native build of the CLI, or allow local connections of the app, and start the agent again." For a start check, this is the `message` of `StartCheck::BusConnection`. With no mark, the error keeps the text of today. The docs page of known limits gets one line with the same text.
  - **At a start (before the seal):** the CLI's start connection is refused, the CLI reports the bus as `failed`, the start check fails, and the error names the cause. For Codex this also holds for a later thread on a sealed app-server: its start check fails with the same text.
  - **In a turn (after the seal):** a refused process of the CLI (D9), or a refused new connection of the CLI itself, makes a bus tool call fail in the turn. The transcript shows the failed call, the log gets one line, and the member gets one warning (below). When a later check of the driver reports the bus as lost, the error names the cause. Codex has no check of the bus after the start, so for Codex the warning is the signal. If a CLI lists the bus as missing in a later `system/init` after a refused connection is [not tested].
- **A member warning for a refused request after the seal** (proposed). At most one for each token. A warning never changes the state of the member. A refusal before the seal gives no warning, because the start check reports it.
  - "in the tree" (v0.2.0, issue 8): "The bus refused a request with the identity of this agent from another process of its CLI or of its commands, so a tool call of the agent failed. If the agent cannot reach the room, start it again. If this comes again after a CLI update, report it with the version of the CLI."
  - "unknown" (v0.2.0, issue 8): "The app could not confirm that a request with the identity of this agent comes from its CLI, so a tool call of the agent failed. If the agent cannot reach the room, start it again. If this comes again, check your security software and the proxy setting of your system."
  - "other" (can wait, issue 8b): "The bus refused a request with the identity of this agent from a process that is not its CLI."

### 7.6 Pid reuse

A pid can go to a new process after the bound process exits. Step 4 checks the start time first. The lookup checks each candidate again after the read of its sockets on macOS and Linux, and holds a process handle during the read on Windows, so that the owner that the read found is the bound process and not a new process with the same pid. The window without these steps is small; the steps are cheap.

A candidate that does not pass `check` before or after its read is skipped, and the other candidates decide (spike S1). On macOS the system gives no facts of a process of another user: `all_processes` does not list it, `check` gives `Gone`, and the lookup skips it. When the read of a candidate fails and the candidate still passes `check`, the answer is an error.

### 7.7 Codex: one process for each route

R1 binds each Codex token to the app-server that holds its thread. The check then proves "the app-server sent it", not "the thread of this member sent it". This is enough against each agent command, because each command is a child process with its own pid. Section 6.3, point 4, gives the rest.

The Codex factory can run two app-servers at the same time: a new process for a new route while the old one still serves its members (`drivers/codex/factory.rs`, `server`) [code]. Each app-server has its own `PeerProcess`, and the cache key is the bound identity (section 7.1), so a proof of one app-server never counts for the other. When an app-server exits, each Codex member on it starts again with a new token (as today), so no slot keeps the old identity.

The helper process `codex-code-mode-host` runs during a turn [drivers.md]. A nested call of a code-mode script goes through the same dispatch in the core of Codex as a direct call, and an MCP call opens its item in `mcp_tool_call.rs` (`docs/drivers.md`, "Code mode"). That makes a bus call from the helper process unlikely, but it does not prove it. If it calls the bus itself, R1 refuses it (D9). The turn group of S1 and L1 find this (section 11.2).

### 7.8 Replace and revoke

No change of the order of `docs/design-m5.md`, section 10.2. The revoke drops the token and its slot at once. The process of the old moderator then gets `404` for each request, as today. The new actor issues a new token, and its driver binds the new process.

### 7.9 External members and the stdio proxy (deferred)

An external member has no process that the app started, so R1 cannot apply. The stdio proxy `aichatrooms bus-proxy` of PRD 9 would be a child of the CLI that the CLI starts after the seal, so R1 refuses it. A later design for either one must give its own binding (for example a local socket with a peer check, option B2) and must not weaken R1 for the members that the app drives.

## 8. Design of R2 and R3

### 8.1 R2: remove the Claude launch file after the start check (after v0.2.0, O8)

- When the start check of `docs/design.md`, section 5.4 sees `room` as `connected` and as the only server, the driver removes `mcp.json` from the launch folder. The folder and the instruction file stay until the process exits, as today.
- A failed remove (for example a sharing violation on Windows) logs a warning and does not fail the start. A failed start removes the folder, as today.
- `--mcp-config` keeps the path in the arguments. The path names a file that no longer exists; that holds no secret.
- The window is the whole start check: usually less than 1 s, at most the start limit of a slow start.
- Condition: the CLI does not read the file again after its start. Spike S1 tests one case with no turn: an MCP reconnect (section 11.2, S1 case 3). A compaction needs a turn and a login; the turn group of S1 and L1 test it. R2 is built only when both pass.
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
    /// Wraps a URL, with a new slot that the bus never sees. Tests only
    /// (issue #562): in the product, `TokenTable::issue` is the only maker
    /// of a `BusUrl` (`with_peer`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(url: String) -> Self;
    /// New (#431, issue #562): the URL with the slot of the token table.
    pub(crate) fn with_peer(url: String, slot: Arc<BusPeer>) -> Self;
    /// The URL itself. Use it only to give it to the CLI.
    pub fn expose(&self) -> &str;
    /// New (#431): the slot that the driver binds.
    pub fn peer(&self) -> &BusPeer;
}

/// New (#431, issue #562): the process that a `PeerProcess` accepts now
/// (section 7.1, "The bound process").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerState {
    /// Not sealed, and nothing learned: the leader or one direct child of the
    /// leader can pass, and the first one that passes is learned.
    Learning,
    /// Only this process passes: the learned identity, or the leader after a
    /// seal with nothing learned.
    Bound(ProcessIdentity),
}

/// New (#431): the record of one started CLI process (section 7.2).
#[derive(Debug)]
pub struct PeerProcess { /* leader, Mutex<LearnState>: one state for the learned identity and the seal */ }

impl PeerProcess {
    /// A process that `process/` started.
    pub fn new(leader: ProcessIdentity) -> Arc<Self>;
    /// Issue #562: the identity of the started process.
    pub fn leader(&self) -> ProcessIdentity;
    /// Issue #562: the process that passes now.
    pub fn state(&self) -> PeerState;
    /// Issue #562: true after `seal` (for `before_seal` of `PeerRefused`).
    pub fn is_sealed(&self) -> bool;
    /// Issue #562: the processes that can pass now, from one read of the
    /// process table (`platform::all_processes`): the bound identity, or,
    /// while `Learning`, the leader and each direct child of the leader
    /// (`platform::is_child_of`). While `Learning`, empty when `all` does not
    /// hold the leader with its start time. The bus gives this list to the
    /// lookup of the owner (`loopback_connection_owner`).
    pub fn candidates(&self, all: &[ProcessFacts]) -> Vec<ProcessIdentity>;
    /// Issue #562: the learn step for the owner of one connection, in one
    /// step under the lock: the read, the check and the write. An owner that
    /// `candidates(all)` does not hold gives `false` and sets nothing. Else,
    /// while nothing is learned and the state is not sealed, `owner` becomes
    /// the learned identity. True when `owner` is the bound process after
    /// that step. After the seal it sets nothing.
    pub fn learn(&self, owner: ProcessIdentity, all: &[ProcessFacts]) -> bool;
    /// Ends the learn step. The driver calls it when the start check passed.
    pub fn seal(&self);
    /// The test process. Tests and the FakeDriver only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn own_process() -> Arc<Self>;
}

/// New (#431): the bind slot of one token.
#[derive(Debug, Default)]
pub struct BusPeer { /* one Mutex for the bound Option<Arc<PeerProcess>> and the refused mark, tokio::sync::Notify */ }

impl BusPeer {
    /// Binds the token to `process`. A slot that holds another process takes
    /// the new one only when the leader of the old one is gone. A bind of the
    /// process that the slot holds already (the same `Arc`) is `Ok` and
    /// changes nothing, also not the mark.
    ///
    /// # Errors
    ///
    /// `DriverError::Protocol` when the slot holds another live process.
    pub fn bind(&self, process: Arc<PeerProcess>) -> DriverResult<()>;
    /// The bound process, if any.
    pub fn bound(&self) -> Option<Arc<PeerProcess>>;
    /// Waits until `deadline` (tokio time) at the latest for a bind. The bus
    /// calls it with one deadline for the wait for a place and the wait for
    /// the bind together (section 7.1, step 3; issue #563 changed the
    /// `limit` of #562 to a deadline, so no wait with no limit exists).
    /// `None` when no bind came before the deadline.
    pub async fn wait_bound(&self, deadline: tokio::time::Instant) -> Option<Arc<PeerProcess>>;
    /// New (#431): the bus refused a connection of the class "in the tree"
    /// or "unknown" for this token (section 7.5). The bus calls it.
    pub fn mark_refused(&self);
    /// True after `mark_refused` and before the next bind. The driver reads
    /// it to name the cause in a bus error.
    pub fn refused(&self) -> bool;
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
/// New (#431): true where the bus runs the peer check. In v0.2.0 true only
/// on macOS (O9 no): a rule of the build, never a setting.
pub const PEER_CHECK_ON: bool;
/// On a system where `PEER_CHECK_ON` is false, returns
/// `ErrorKind::Unsupported`; the bus does not call it there.
pub fn loopback_connection_owner(
    candidates: &[ProcessIdentity],
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> std::io::Result<Option<ProcessIdentity>>;
```

The learn step builds its candidates with the existing `platform::all_processes` and `platform::is_child_of`, through `PeerProcess::candidates` (issue #562): the bus reads the process table once and gives the snapshot to `candidates` and to `learn`, so the rule "the leader or a direct child" stays in one place.

One public function in `process/platform.rs` removes duplicate candidates, checks each candidate with `check` before and after its read, and counts the holders. Each system file gives `PEER_CHECK_ON` and a private read of one process. This split is not a contract: issue 9 can change it for the Windows form. `LoopbackChild` (feature `test-support`) is in each system file; the Windows form answers `ErrorKind::Unsupported` for each start.

### 9.3 `bus_mcp/`

```rust
// bus_mcp/server.rs
/// New (#431): the longest wait of a request with a valid token for its bind.
pub const BIND_WAIT: Duration = Duration::from_secs(2);
/// New (#431): the longest time of one peer lookup.
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(1);
/// New (#431): requests of one member in the peer steps at the same time.
pub const MAX_PEER_PENDING: usize = 4;

/// New (#431): the owner check of a connection. Production uses the OS
/// (`process::platform::loopback_connection_owner`); tests give a fake.
pub trait PeerLookup: Send + Sync {
    fn owner(&self, candidates: &[ProcessIdentity], client: SocketAddrV4, server: SocketAddrV4)
        -> std::io::Result<Option<ProcessIdentity>>;
}

impl BusServer {
    /// Unchanged signature: uses the OS lookup when `platform::PEER_CHECK_ON`,
    /// else runs no peer check (Windows and Linux in v0.2.0).
    pub async fn start(hub: HubHandle, store: Store) -> Result<Arc<Self>, BusError>;
    /// New (#563): true when this server runs the peer check.
    pub fn checks_peers(&self) -> bool;
    /// New (#563): the channel of `BusEvent`s. `state.rs` calls it once,
    /// before the supervisor starts; the bus uses `try_send` only.
    pub fn send_events_to(&self, events: mpsc::Sender<BusEvent>);
    /// New (#431): with another lookup, and always with the peer check (on
    /// each CI system). Tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn start_with_lookup(
        hub: HubHandle, store: Store, lookup: Arc<dyn PeerLookup>,
    ) -> Result<Arc<Self>, BusError>;
}

/// New (#431): the reason of a refusal with a valid token. In the log and in
/// `BusEvent::PeerRefused` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRefusal { NotBound, Gone, OtherProcess, Unknown }

/// New (#431): who the refused owner is. For the message only, never for access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedOwner { InTree, Unknown, Other }

// bus_mcp/mod.rs (#563)
pub enum BusEvent {
    PeerRefused { member: MemberId, reason: PeerRefusal, owner: RefusedOwner, before_seal: bool },
}
/// The capacity of the channel of `BusEvent`s that `state.rs` makes.
pub const BUS_EVENT_CAPACITY: usize = 64;
/// The cause and the next step of section 7.5.
pub const PEER_REFUSED_CAUSE: &str = "The app could not confirm ...";
/// `message` with the cause when `refused`; else `message` as it is.
pub fn with_peer_cause(message: String, refused: bool) -> String;

// supervisor/manager.rs (#563)
/// `spawn_supervisor_with`, and the manager reads the `BusEvent`s.
pub fn spawn_supervisor_with_bus_events(
    rx: mpsc::UnboundedReceiver<SupervisorCommand>, deps: SupervisorDeps,
    options: SupervisorOptions, bus_events: mpsc::Receiver<BusEvent>,
) -> JoinHandle<()>;

// bus_mcp/tokens.rs
// `Entry` keeps `Arc<BusPeer>` next to the hash. `resolve` returns the
// `MemberRef` and the slot. `issue` makes the slot and puts it in the `BusUrl`.
// Issue #562: `pub fn resolve(&self, token: &str) -> Option<(MemberRef, Arc<BusPeer>)>`;
// `resolve_url` (and so `BusServer::resolve`) keeps `Option<MemberRef>`.
```

`BusEvent::PeerRefused { member: MemberId, reason: PeerRefusal, owner: RefusedOwner, before_seal: bool }` (new) goes to the supervisor manager through one bounded channel that `state.rs` makes; the bus uses `try_send` only. The bus sends at most one `PeerRefused` for each token, bound record, phase and class (section 7.5), so for each token and record the supervisor gets at most three before the seal and three after it, one for each class. Issue 8 shows the warning at the first of them after the seal with the class "in the tree" or "unknown", so a report of the class "other" never hides it. In v0.2.0 the supervisor writes one log line for it, and shows the member warning of issue 8 for the classes "in the tree" and "unknown" after the seal; the class "other" can wait (issue 8b). No `PeerRefused` changes the state of a member (section 7.5). No new Tauri command and no new Tauri event: the member error of a failed start uses the existing path of `StartCheck` errors. No migration.

### 9.4 Drivers

- `drivers/claude/driver.rs`: `Session::spawn` makes a `PeerProcess` from `child.control.identity()` and binds `cfg.bus_url.peer()` to it before its first `await`. The driver seals it after the `mcp_status` check passed. The #490 retry makes a new `PeerProcess` for the second process; the bind passes because the first leader is gone.
- `drivers/codex/`: the server keeps one `PeerProcess` for its app-server; the driver binds each `BusUrl` to it before it writes `thread/start` or `thread/resume`, and seals it at the first start check that passes on that process.
- Both: when a check of the driver reports the bus as lost and `cfg.bus_url.peer().refused()` is true, the error holds the cause and the next step of section 7.5 (for a start check, in the `message` of `StartCheck::BusConnection`).
- Both, on each system: the binds and R3. On Windows and Linux in v0.2.0 the binds have no effect, because the bus runs no peer check there.
- Both: `NO_PROXY` and `no_proxy` in `extra_env` (R3; for Claude Code the agent launch builds `extra_env` in `drivers/claude/launch.rs`), with one shared helper in `drivers/mod.rs` (new: `fn loopback_no_proxy(env: &AgentEnv) -> Vec<(String, String)>`; one entry on Windows, two elsewhere).
- `drivers/fake.rs`: binds one shared, sealed record of the test process (`fake::test_process_peer`, from `PeerProcess::own_process()`) at `start` and `resume`, with the same `cfg` as that function. One shared record, because a slot refuses a second record of a live process (issue #563).

### 9.5 Rules that change

| Document | Rule | Change |
| --- | --- | --- |
| `docs/design.md`, section 5.1 | "The boundary is loopback and the member token." | The boundary is loopback, the member token and the process of the bind |
| `docs/design.md`, section 5.1 | "this is safe only because no step before the `404` waits" | A request with a valid token can wait at most `BIND_WAIT` for its bind, at most `MAX_PEER_PENDING` for each member. A request with no valid token still waits for nothing |
| `docs/design.md`, section 5.1 | The order of the checks | The peer check comes after the token check and before `Host`, `Origin`, the method and the member slot |
| `docs/design.md`, section 5.1 | "The supervisor calls `issue` before each `start` and each `resume`, so each process start has a new token." | Add the #490 exception and the rebind rule of section 7.2 |
| `docs/design.md`, section 5.4 | The Claude launch file is removed when the process exits | Only when R2 ships: after the start check, and the folder when the process exits |
| PRD 9, PRD 12 | Section 10 | Proposed text |

## 10. PRD and README text (applied by PR #620, issue #564)

The owner approved this text on 30 December 2026 (O5), with the variant for O9 no applied. Each claim in it is no wider than section 6.3.

### 10.1 PRD 9, "Requirements"

Add after the first point:

> - (v0.2.0, #431) A token is usable only by one process: the CLI process that opens the bus connection of the member. That is the program that the app started, or one direct child of it that connected before the start check ended (a CLI that starts through a launcher). For Codex it is the app-server that holds the thread. The bus serves a request only when the OS shows that the client end of its loopback connection belongs to that process, and refuses it with `404` when it cannot tell. No setting turns this check off. A second process of a CLI that calls the bus for the same member is refused. `docs/design-agent-identity.md` gives the rule. This applies on macOS. On Windows and Linux the bus does not check the process yet (PRD 12).

Change the paragraph of `aichatrooms bus-proxy`: add "Such a proxy is a child of the CLI, so the check of the bus refuses it. It needs its own binding before it can be built."

### 10.2 PRD 12, replace "The member token is not private between agents"

> - **The bus identity of an agent** (issue #431). Each agent runs as the OS user of the app. On macOS, the token of a member is usable only by the CLI process that the app started for that member (PRD 9). A copy of the token in another process, also in a command of an agent, gives no access. A copy can still be read: the Claude launch file holds the token while the process runs; a Codex token is in no file of the app. What stays:
>   - A program of the same OS user that can read or change the memory of the CLI process of another member, or of the app, can act as that member. Windows permits this by default; Linux when the `ptrace` setting permits it; macOS refuses it for a program with the hardened runtime, and for a program without it the developer tools access of the user decides.
>   - An agent that can run a command with no sandbox can change the programs and the settings that the other agents start with, and the database of the app. That is each agent on Full auto, a command that the user accepted ("Allow once", "Always allow", each accepted command of Codex), a command that an allow rule in the user's own Claude settings permits, and an agent in a repository that the user trusts (its hooks load at the next start).
>   - A Codex agent on Edit in worktree can write the temp folder. If a CLI loads code or settings from there at its start is not verified.
>   - All Codex members of a route share one app-server process, so the check proves the process, not the thread.
>   - An agent that can read the data directory can still read each transcript.
>
>   So on macOS the moderator is a boundary for the bus against the other agents only for agents on Ask and Edit in worktree, in a repository that the user did not trust, with no allow rule in the user's Claude settings that permits a command. It is not verified for a Codex agent on Edit in worktree (the temp folder).
>
>   On Windows and Linux the bus does not check the process yet: there, an agent that can read the data directory can act as another member, as in v0.1.0.

In "The gate (M5)", change "and with the token of the moderator an agent could decide its own messages" to "and an agent that acts with all the rights of the user could act as the moderator (see "The bus identity of an agent" above)".

### 10.3 README "Known limits" (or the page "Known limits and troubleshooting" of the documentation site, PR #539)

Replace the point about the bus identity with:

> - On macOS, the bus identity of an agent works only from the program that the app started for that agent. The moderator is a boundary between agents only for agents on Ask or Edit in worktree, in a repository that you did not trust, and with no allow rule in your Claude settings that permits a command. An agent on Full auto, a command that you allowed to run with no sandbox, or the hooks of a repository that you trust act with all the rights of your user account: they can change the programs and settings that the other agents start with, and so act as another agent, also as the moderator. All Codex agents share one Codex program. This is not verified for a Codex agent on Edit in worktree (it can write the temp folder) (issue #431). On Windows and Linux the app does not check this yet: there, an agent that can read the app's data folder can act as another agent.
> - If an agent does not start with the error "The app could not confirm that the bus connection comes from the CLI of this agent", install the native build of the CLI, allow local connections of the app in your security software, or check the proxy setting of your system.
> - A proxy setting of the system (macOS network settings, Windows Internet options, a PAC file) is not changed by the app. If it sends local connections to a proxy, the agents cannot reach the room.

### 10.4 `docs/drivers.md`

A new section "The bus identity (#431)" with the result of spike S1 and of L1. The "Never log" row of the Claude MCP configuration file changes only when R2 ships.

## 11. Test plan

### 11.1 Unit and integration tests (no real CLI)

Bus (`bus_mcp/server.rs` tests, with a fake `PeerLookup`):

- A bound token from the bound process: the tool runs.
- A bound token from another process: `404`, no tool runs, the hub gets no command, the member slot is not taken, one warning, one `PeerRefused`.
- A token with no bind: the request waits, and a bind in `BIND_WAIT` lets it run; no bind gives `404` after `BIND_WAIT` (tokio time).
- `MAX_PEER_PENDING` + 1 requests of one member in the peer steps: the last one waits for a place; it passes when a place frees in `BIND_WAIT`, and gets `404` at `BIND_WAIT` from the start of step 3 when none frees (tokio time). The member slots stay free for proven connections.
- An unknown token: `404` at once, with no wait and no lookup.
- A lookup error and a lookup over `LOOKUP_LIMIT`: `404` (fail closed).
- A bound process that is gone or reused (start time differs): `404`.
- The learn step: before the seal, a connection of the leader or of a direct child passes and is learned; a connection of another process does not; after the learn, only the learned identity passes; after the seal with nothing learned, only the leader passes. Two learns of different owners at the same time: exactly one passes.
- More than one candidate holds the socket: `404`.
- `PeerRefused` carries `InTree` for the bound identity or a descendant, `Unknown` for a wait that ended, a lookup error and more than one holder, and `Other` for another process. `InTree` and `Unknown` mark the slot, `Other` does not, and a new bind clears the mark. No `PeerRefused` changes the state of a member (a supervisor test with the moderator).
- `BusServer::start` on a system where `PEER_CHECK_ON` is false runs no peer check; `start_with_lookup` checks on each system.
- The cache: one lookup for each pair of connection and bound identity; a new bind on the same connection needs a new lookup; two app-servers (two `PeerProcess`) never share a proof.
- A revoke, then a request on an open connection that was proven: `404`.
- `bind` of a second process while the first leader is alive: refused, and the first holds; after the first leader is gone, or reused (the same pid with another start time): accepted.
- The warning and `PeerRefused` come one time for each token, bound record, phase and class: many refusals of each class give one of each for each class before the seal and after it, and only the first refusal of a phase with no candidate reads each process for its class. A report of the class "other" first does not hide a later report of "unknown" (a lookup error after the seal) or of "in the tree" (a child of the bound process after the seal, a grandchild of the leader before it, with the mark, so that the failed start names the cause). A full event channel drops `PeerRefused` and the request still gets its answer at once.
- The property test of the bus connections (`docs/design.md`, section 5.1) keeps its rules with the peer check on.

Platform (`process/platform/*` tests; in v0.2.0 the macOS form, and on the other systems the `Unsupported` answer):

- The test process opens a loopback connection: `loopback_connection_owner` finds its own identity.
- `None` for a wrong port, a wrong remote address, a dead identity and a reused pid (start time differs).
- A child process (a test helper of `test-support`) opens the connection: the parent is not the owner, the child is.
- A connected UDP socket with the same address pair as a TCP connection is never a holder; the real info of a connection with one field changed (the kind, the protocol, the family, the IPv4 and IPv6 flags) never matches.
- A holder with more than 256 descriptors (its socket at descriptor 400) is found: the second read of a full descriptor list.
- The shared body with fakes, on each system: a read error of a live candidate is an error; a read error of a candidate that ended, a failed check before or after the read, and a read that finds the process gone are skips.

Drivers (fake CLIs, as in `tests/claude_driver.rs` and `tests/codex_driver.rs`):

- Claude: the slot is bound to the identity of the started child before the first control request, and sealed after the start check.
- Claude, #490: a fake CLI that refuses `--thinking-display` and exits. The second start binds a new `PeerProcess`; the bind is accepted, the agent starts, and the slot holds the second leader.
- Codex: each slot is bound to the app-server `PeerProcess` before the `thread/start` line is written (order test on the fake server); the seal comes at the first start check that passes; a failed first start check does not seal.
- Both: a failed bus check with the mark gives the cause and the next step of section 7.5; with no mark, the text of today. Claude: the same for a failed bus check of a `system/init` after the seal.
- R3: `extra_env` holds `NO_PROXY` and `no_proxy` with the same value: the union of the user's two values and the two loopback names, each one time; one variable on Windows.

Supervisor (issue 8): one warning for each token after the seal for `InTree` and `Unknown`; none before the seal, and none for `Other` until issue 8b. No warning changes the state of a member, also of the moderator.

Architecture (`tests/architecture.rs`):

- `BusPeer::bind` is called only in `drivers/claude/`, `drivers/codex/` and `drivers/fake.rs`.
- `loopback_connection_owner` has `unsafe` only in `process/platform/`.

Scenario (`tests/m5_scenario.rs`, owned by issue 4): the bus starts with `start_with_lookup` and a fake lookup that names the owner of each connection. The token of the moderator is bound to a `PeerProcess` of another identity (not the test process). A request with the moderator token from the test process gets `404`, and the gate item stays undecided. With the owner set to the bound identity, the same request decides the item. So the test fails if the check is missing.

### 11.2 Spike and live checks (the owner approves each run)

**S1: the bus connection of each CLI (no turn, no login).** Issue 1. A live test file `live_identity.rs` (new). It starts the real CLI through `process/` with a throwaway home folder, cache folder, `CLAUDE_CONFIG_DIR` and `CODEX_HOME` for each case (with no login a Claude process still answers control requests, and a Codex thread starts and serves `mcpServer/tool/call` [drivers.md]), and a real bus with the peer check in record mode (the test records the owner of each connection and refuses nothing). It spends no turn. Cases:

1. Claude: the owner of each start connection, and of the connection after the reconnect of case 3.
2. Codex: two threads on one app-server, and one `mcpServer/tool/call` of `members` for each thread with no turn: the owner of each connection.
3. Claude: remove `mcp.json` after `mcp_status` shows `connected`, then make the CLI connect again (the control request `mcp_reconnect` when the CLI has it, else a bus that refuses one request). Record if it connects with no file.
4. After each case, search the throwaway folders for the token text. Record only "found" or "not found" and the kind of file.
5. With `HTTP_PROXY` and `http_proxy` set to a local test listener and no `NO_PROXY`: record if the CLI sends the bus request to the listener. Then the same with the R3 value.
6. An npm install of each CLI, when the owner gives one (`AICHATROOMS_LIVE_NPM_CLAUDE`, `AICHATROOMS_LIVE_NPM_CODEX`): cases 1 and 2 again. A version manager that starts Node through a shim can add one more level (a grandchild) [not tested]; record it.
7. The largest number of parallel new connections of each CLI at its start (input for `MAX_PEER_PENDING`).

**Pass criterion of S1.** For each CLI process, each recorded connection has one and the same owner, and that owner is the leader or a direct child of it. For Codex this holds over both threads and their tool calls; for Claude over the start connections and the reconnect. R1 learns one process, so a CLI with two owners fails S1 even when each owner is a direct child.

**S1-T: the turn cases, in record mode (about 3 real turns and 1 compaction step).** Issue 1, a second group, before any product issue. The same record mode, with the real login (the test does not read or change the login: it uses the user's own CLI folders, as the other live tests do, and searches only its own throwaway folders):

1. A Claude agent starts a subagent that calls `members` (1 turn).
2. A Codex agent calls `members` in a turn (1 turn).
3. A Claude agent calls `members` after a compaction (1 turn and 1 compaction step).

Pass: the same criterion as S1, with these connections added. This moves the turn cases before the build, so a CLI feature that calls the bus from a second process stops the build before any product code.

The macOS run uses `lsof` with no admin right (only "leader", "child", "grandchild" or "other" goes to the result). The Windows run (cases 1, 2, 4, 5, 6 and 7, issue 1b) comes after v0.2.0 (O9 no) and uses the Windows form of the lookup of issue 9 only. No Linux run.

**What S1 can stop.** If a case shows two owners for one CLI process, or an owner that is neither the leader nor a direct child, R1 as designed cannot ship for that CLI. No product issue starts until the owner decides. The options then: drop R1 for that CLI, learn a second process (a new design round), or one app-server for each member (Codex only; against PRD 2, D11).

**The result of S1 (30 December 2026).** S1 (run 2) and S1-T (run 1) passed on macOS for claude 2.1.358 and codex-cli 0.177.4, both native programs. S1 run 3 added case 6 with the npm packages, and it passed: claude 2.1.358 (the link of the package points to a native program, so no launcher process starts) and codex-cli 0.180.0 (the Node launcher). Each connection of each CLI process had one owner, the leader, also for a Claude subagent, after a compaction, and for two Codex threads. R1 as designed can ship for both CLIs on macOS, so issues 2 to 6 and 8 go on (O1, O9). `docs/drivers.md`, "The bus identity (#431)", gives each case. Points for the issues:

- Case 7: at most 2 parallel connections at a start (Codex, one for each thread). `MAX_PEER_PENDING` stays 4.
- The Codex driver sends `mcpServerStatus/list` at each start and resume. For it, Codex sends `GET` requests to the bus: one to the bus URL and seven to well-known OAuth metadata paths, then a short connection with `initialize` and `tools/list`. Each came from the leader. The rule of section 7.1 needs no change: a path with no live token stops at step 1, and the `GET` of the bus URL passes steps 3 to 5 and gets `405` at step 6. Issue 4 adds a test for each (`docs/drivers.md`, "For issues #562 and #563").
- Issue 2: a pid of the candidates can end before the lookup. The lookup skips it and decides with the other pids (`docs/drivers.md`, "For issue #561").
- The npm launcher of Codex: the owner of each connection had the pid and the start time of the started process. With a Node that has `process.execve`, the launcher replaces itself with the native program at the same pid [vendor]. So the learn step of a direct child (section 7.2, O3) did not run with a real CLI. The identity of a bind stays the pid and the start time only, so that a bind stays valid after such an `exec`. Issues 3 and 4 test the learn step with a fake launcher (`docs/drivers.md`, "The npm launcher of Codex and O3").
- Not tested: a child of a launcher with a real CLI (Windows, or a Node with no `process.execve`), a version manager shim, and S1-T with an npm install. On Windows, issue 1b owns case 6. Each later version of a CLI needs S1 and S1-T again. The release condition (L1 and L2, O4) stays.

**L1: the tool calls of a real turn, with the check on (7 turn rows and 1 compaction step, cap 8).** After issue 4 merges. A room with one Claude agent and one Codex agent on Edit in worktree, and the real moderators of `live_m5`. The moderator turns count in the cap. The first text of this section said about 4 turns and a cap of 5. But each new session has a first turn, and the first turn text of the product forbids a bus call: the four sessions (two agents, the Claude Code moderator, and the Codex moderator after the Replace) add 4 turns with no bus call, and steps 1 and 2 share one turn (#565; `docs/drivers.md`, "L1: the real bus with the check on (#565)").

1. The Claude agent calls `members` (1 turn).
2. The Claude agent starts a subagent that calls `members` (1 turn).
3. The Codex agent calls `members` (1 turn).
4. A compaction of the Claude agent (1 compaction step), then one more bus call (1 turn; also the second condition of R2).

Pass: each bus call passes the check (no `PeerRefused`), and the result names the owner of each connection.

**L2: one run of the default groups of `live_m5`** after issue 4 merges (`allow`, `refuse`, `replace`, `export`: 14 planned real turns, cap 16). Pass: as today, with no `PeerRefused`.

**Release condition (O4).** L1 and L2 pass on macOS before the release PR of v0.2.0 into `main`. **Met on 30 December 2026:** three runs passed on macOS with claude 2.1.358 and codex-cli 0.177.4 (L1 with the recording wrapper, L1 with the product launch, and L2), with no refusal of the bus peer check (`docs/drivers.md`, "The runs of 30 December 2026"). Cost: 7 turn rows of L1 and 14 planned real turns of L2, and 1 compaction step (cap 8 + 16). If L1 or L2 shows a refusal of a real CLI after issue 4 merged, the release holds R1: revert issue 4 on `develop` before the release PR (there is no switch, O6), and the owner decides the next step. R1 is not on Windows and Linux in v0.2.0 (O9 no), so this release has no Windows or Linux step for R1. The later release that turns R1 on there (issue 9) has its own condition: issue 1b, and on Windows one Claude agent and one Codex agent that answer in a room at the install step.

No live check tries to take an identity. The refusal path is proven by the unit tests with a fake lookup and by the platform tests.

## 12. Windows and Linux

In v0.2.0 the bus runs the peer check only on macOS (`platform::PEER_CHECK_ON`, a rule of the build, never a setting; O9 no). On Windows and Linux the drivers still bind (no effect), R3 applies, and the limit text of v0.1.0 stays. The two points below are for the later release that turns R1 on there (issue 9).

- **Windows** (after v0.2.0): the lookup uses `GetExtendedTcpTable` with a handle of each candidate (section 7.3). Memory of another process of the same account is readable by default, also of the app, so limit 6.3 point 1 is wider there, and the README says so. A CLI from npm starts as `node.exe` with a script (`docs/windows.md`, "The environment and the CLI discovery"; `platform::program_command`) [code]. For Codex the native program is then a child of `node.exe` [vendor], and the learn step of section 7.2 binds it. S1 case 6 on Windows checks this. Security software can send loopback connections through its own process; then the bus refuses, and the member error of section 7.5 tells the user. A later issue records such products. `docs/windows.md`, "Not verified on Windows", gets two lines: "The owner of the bus connection of each CLI, also with an npm install (S1 of #431)" and "The Codex sandbox and the bus identity (#431)".
- **Linux** (after v0.2.0): the lookup reads `/proc` (no `unsafe`), and needs a CLI process that the same user can inspect (dumpable). The `ptrace` setting of the distribution decides limit 6.3 point 1. An AppImage changes nothing: the lookup reads the sockets of the CLI process, which the core starts through `process/`. A later issue checks each CLI version on Linux. `docs/design-m4.md`, section 11.5, "Not verified on Linux", gets one line for S1.
- **macOS:** the lookup reads the descriptors of the candidates with `libproc` calls. The review probe showed that this works for a test program with the hardened runtime and with a refused debugger [review probe]. S1 confirms it for the real CLIs.

## 13. Decisions for the owner

**The decisions are made.** The owner answered each question on 30 December 2026, each one as recommended. The answer is under each question.

The rule for an open or a changed answer: each issue waits for the answers that it needs. An open question does not take its recommendation by silence. Without an answer to O1 and O2, nothing of #431 is built and no live step runs.

| Issue | Needs the answers to |
| --- | --- |
| 1. S1 and S1-T | O2 |
| 1b. S1 on Windows and with npm | O1, O2, O9 (after v0.2.0, because O9 is no) |
| 2. The lookup (macOS) | O1, O9 |
| 3. The bind slot and `PeerProcess` | O1, O3 |
| 4. The bus check, the drivers, R3 | O1, O3, O6, O7, O9 |
| 5. The text | O1, O5, O7, O9 |
| 6. L1 and L2 | O1, O4 |
| 7. R2 | O8, and the results of S1 case 3 and L1 step 4 |
| 8. The warning "in the tree" and "unknown" | O1 |
| 8b. The warning "other" | O1 |
| 9. R1 on Windows and Linux | O1, O9 |

**O1. Do you want the app to stop other agents from using an agent's bus identity, in v0.2.0?**
The rule (R1): a token works only from the CLI process that the app started for that member; the bus refuses when it cannot tell, and no setting turns this off.
- **Owner, 30 December 2026: yes.**
- Recommendation: yes, after S1 passed.
- Yes builds: issues 2 to 6 and 8 after S1 passed, on the systems of O9.
- No builds: nothing of R1. v0.2.0 keeps the limit of v0.1.0, and the README says so.

**O2. May I run the spike S1 now?**
On macOS: real CLIs, no turn and no login for the first group; about 3 real turns and 1 compaction step for the turn group (S1-T); throwaway folders. Later on Windows at your machine (issue 1b).
- **Owner, 30 December 2026: yes.**
- Recommendation: yes.
- Yes builds: issue 1 and its runs. Its result can stop the build before any product code.
- No builds: nothing of #431; R1 is not built with no evidence.

**O3. A CLI installed through npm starts through a small launcher program. Should the app accept the one program that the launcher starts directly, if it connects before the agent's first turn?**
Each other process is refused. At the start of an agent, a refusal stops the start with an error that names the cause and the next step. After the start (in a turn), a refused process shows as a failed tool call in the turn, one log line and one warning on the member with a next step; the warning does not change the state of the member. If a check of the driver then reports the bus as lost, the member error names the same cause. For Codex, the warning is the only signal on the member in a turn.
- **Owner, 30 December 2026: yes.**
- Recommendation: yes.
- Yes builds: the learn step of section 7.2 (option (b) below).
- No builds: option (c): the app refuses each launcher install with a clear error; such users must install the native build of the CLI.

**O4. Should two live runs on macOS be a condition of the v0.2.0 release, after R1 is built?**
L1: about 4 real turns and 1 compaction step. L2: the default groups of `live_m5`, 14 planned turns (cap 16).
- **Owner, 30 December 2026: yes.**
- Note (#565, after the decision): the built L1 plans 7 turn rows and 1 compaction step, cap 8, not about 4 turns (section 11.2 gives the reason).
- Met on 30 December 2026: L1 (with the recording wrapper and with the product launch) and L2 passed on macOS (section 11.2).
- Recommendation: yes.
- Yes builds: issue 6 is a release condition. A refusal in a run means a revert of R1 before the release.
- No builds: R1 does not ship in v0.2.0. With no switch (O6), R1 must not ship with no proof from real turns; it waits for a release that has the runs.

**O5. Do you accept the qualified limit text for the PRD and the README (section 10)?**
It says that the moderator is a boundary between agents only on Ask and Edit in worktree, in a repository that you did not trust, with no allow rule in your Claude settings that permits a command, and that it is not verified for a Codex agent on Edit in worktree (the temp folder), on Windows or on Linux.
- **Owner, 30 December 2026: yes.**
- Recommendation: yes.
- Yes builds: issue 5 applies section 10 as written.
- No builds: issue 5 waits for your changes to the text; nothing of R1 ships without a limit text.

**O6. Should there be no setting, switch or variable that turns R1 off?**
- **Owner, 30 December 2026: yes.**
- Recommendation: yes.
- Yes builds: no switch. A refusal of a real CLI is fixed in the code or by a revert.
- No builds: a hidden setting that turns the check off, with its own design round (what it shows, who can set it, and that an agent cannot set it).

**O7. Should each agent get `127.0.0.1` and `localhost` added to its proxy exceptions (`NO_PROXY` and `no_proxy`, both set to the union of your two values)?**
The agent's commands see the same values.
- **Owner, 30 December 2026: yes.**
- Recommendation: yes.
- Yes builds: R3 in issue 4, together with R1.
- No builds: no change of the proxy variables. Then R1 refuses each agent of a user whose CLI sends local requests to a local proxy, and today such a proxy can see the token; the README names it.

**O8. May the removal of the Claude launch file after the start (R2) wait for a release after v0.2.0?**
After R1 it only keeps the token out of backups and syncs of the data folder.
- **Owner, 30 December 2026: yes.**
- Recommendation: yes, let it wait.
- Yes builds: nothing now; issue 7 later.
- No builds: issue 7 in v0.2.0, after S1 case 3 and L1 step 4 show that the CLI does not read the file again.

**O9. Should R1 ship on Windows and Linux in v0.2.0, with no run of a real CLI there?**
R1 fails closed and has no switch. On Windows only issue 1b (at your machine) and the check by hand at install exist; on Linux no run exists, and the check needs a CLI that the user can inspect.
- **Owner, 30 December 2026: no.**
- Recommendation: no. The risk of a yes: a lookup that fails for a real CLI on a system with no run stops each agent there, and the user has no switch to recover. The cost of a no: Windows and Linux keep the limit of v0.1.0 for one more release, and the text says so.
- Yes builds: R1 on each system, with the Windows check at install as the only proof there.
- No builds: R1 only on macOS in v0.2.0 (a rule of the build for each system, not a setting). Windows and Linux keep the v0.1.0 behaviour and the limit text. Windows gets R1 in a later release when issue 1b and the install check passed; Linux when a run exists.

### The launcher options of O3

| Launcher option | Cost | What stays open | What the user sees |
| --- | --- | --- | --- |
| (a) The app finds the real program in the npm package and starts it directly | Medium: provider-specific knowledge of the package layout in `drivers/` or `providers.json`, for each CLI and each system; the variables that the launcher sets are lost | A new package layout breaks the start until the app follows; the app runs a program that the user did not name | The agent works; after a CLI update it can fail to start with a "CLI not found" error |
| (b) Accept the one direct child that connects before the seal (recommended, O3 yes) | Medium: the learn step and the seal (section 7.2) | A launcher that starts the real program as a grandchild (for example through a version manager shim, not tested), or that starts it again later, is refused. A hook or helper of the CLI that connects first makes the start fail (section 7.2) | The agent works; a refused case shows the error of section 7.5 |
| (c) Refuse each launcher install with a clear error (O3 no) | Small | Each npm install of Codex on Windows, and on Unix with an older Node, does not work | The agent does not start; the error names the cause and says to install the native build |

## 14. Not verified

Each item is [not tested] in this project. The issues name the test or the spike that closes it.

- Which process opens each bus connection of each real CLI, and that it is one and the same process. Tested on macOS on 30 December 2026 for claude 2.1.358 and codex-cli 0.177.4 (section 11.2, "The result of S1"): the start, a Codex tool call with no turn and two threads, a tool call in a turn, a Claude subagent and a call after a compaction. The real bus with the check on: L1 (with the recording wrapper and with the product launch) and L2 passed on macOS on 30 December 2026 with the same versions, with no refusal of a request of a real CLI. In L1 the helper `codex-code-mode-host` ran in the step `calls`, and each bus connection had the leader as its owner (`docs/drivers.md`, "The runs of 30 December 2026"). These runs were on macOS only, in a test build of the core, with no start of the built app, and not on Windows or Linux. Still not tested: other CLI versions, a resume of a session, and a bus call of the helper `codex-code-mode-host` itself (no run showed one).
- The largest number of parallel new connections of each CLI at its start on the real bus (S1 case 7 gave 1 for Claude Code and 2 for Codex on the recording bus, which closes no idle connection).
- The same with a version manager shim, and on Windows (issue 1b). An npm install on macOS passed S1 case 6 on 30 December 2026 (claude 2.1.358, codex-cli 0.180.0), but the Codex launcher replaced itself at the same pid, so a child of a launcher that connects is not tested with a real CLI (section 11.2).
- A CLI lists the bus as missing in a later `system/init` after a refused connection (section 7.5).
- Claude Code does not read the MCP configuration file again after its start: at a compaction (L1). At a reconnect, S1 case 3 showed that the CLI connects again with no file (30 December 2026).
- A CLI writes the bus URL to a file of its own folders with a login and a turn. S1 case 4 found no token in the throwaway folders of a start with no login (30 December 2026).
- A proxy setting of the system. S1 case 5 showed that each CLI sends the bus requests through a proxy of `HTTP_PROXY` when `NO_PROXY` is absent, and goes around it with the value of R3 (30 December 2026).
- The lookup on Linux and on Windows (CI tests the test process only), and with a CLI that makes itself not dumpable on Linux.
- Security software on Windows that sends loopback connections through its own process.
- A sandboxed Codex command (`networkAccess: false`) cannot open a TCP connection to `127.0.0.1`. R1 does not depend on it.
- Claude Code on Edit in worktree asks before a read outside the working directory, and before a write to the settings files of its own worktree. R1 does not depend on it; the boundary text of section 10 does not claim it.
- A CLI loads code or settings from the temp folder at its start.
- The Codex sandbox on Windows.
- The memory rules of each OS for each CLI (section 4.3).
- One connection of the Codex app-server can carry requests of two threads (section 7.1). The cache key covers both cases.

## 15. Issues

`docs/design-agent-identity-issues.md` has the issues, with the files that each one owns. The order: S1 and its turn group S1-T first (no product code), then the platform lookup and the bind slot, then the bus check with the drivers and R3, then the text, then the live checks of the release. The member warning of the classes "in the tree" and "unknown" is in v0.2.0 (issue 8). R2 comes after v0.2.0 (O8). The member warning of the class "other" (issue 8b) and R1 on Windows and Linux (issue 9, O9 no) are marked "can wait".
