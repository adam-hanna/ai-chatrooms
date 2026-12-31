# Your data, logs and privacy

## The privacy facts

- **Local only.** The app keeps its data in a database on your computer. It has no account, no telemetry and no analytics. It sends no data to the authors of the app.
- **The update check.** From version 0.2.0, the app asks GitHub for one public file to find a new version. The requests hold no identifier and no data of your rooms. A switch turns it off: see [The update check](#update-check).
- **The providers get what the agents read.** Each agent is a Claude Code or Codex CLI. The CLI sends your prompts, the messages of the room and the files that the agent reads to its provider, as it does in a terminal. An agent can read files outside its working folder: see [What can leave your computer](#what-can-leave).
- **No credential.** The app stores no login, no API key and no token of a provider. The one exception, from version 0.2.0: the keys of [remote access](../guide/remote-access), only in the key store of your system. The app never logs, shows or exports them. Agents run on your subscription login. With [Use my API key](./settings#api-key) on, the key stays in the memory of the app, and the app never stores, logs or shows it. But on the API-key route the key is also in the environment of the agent: a command that the agent runs can read it.
- **The bus is local.** The agents reach the room through a server of the app on loopback (`127.0.0.1`), on a random port. Each agent has its own token. A request with no valid token gets the error 404.
- **Your settings files stay as they are.** The app never writes to the settings files of a CLI or of the user. It keeps each "Always allow" rule and the trust of each repository in its own database.
- **Agent text is shown as text.** The app drops raw HTML in the Markdown of an agent, loads no remote image, and opens no link.

## What can leave your computer {#what-can-leave}

The app itself sends only the requests of the updater to another computer: the [update check](#update-check) and, after your click, the download. While [remote access](../guide/remote-access) is on (it is off by default), the app also connects to your paired phones, through a relay when no direct path exists, and publishes the relay URL of the computer in a public lookup service. The content of these connections is encrypted from end to end. "The company that runs the relay can see your IP address and when you use the app, but not what you write. A relay that does not follow its protocol can also show all the IP addresses of this computer, also those of your local network, to a device of its choice." "While remote access is on, a device that knows the address of this computer in the app can find its IP addresses. A removed phone and a person who saw the QR code know this address." See [Before you turn it on](../guide/remote-access#before) and [Relays](../guide/remote-access#relays). Each CLI sends the text of its turns to its provider. That text can hold each file that the agent reads.

- The app sets no read limit for an agent. A Codex agent on Ask or Edit in worktree runs a command that only reads with no request, also for a file outside its working folder, for example in your home folder. For Claude Code such a read on Edit in worktree was not tested. See [What an agent can read](../guide/permissions#reads).
- On the API-key route, a command of the agent can read the key from its environment.
- An agent on Full auto can run each command that your user account can run.

Put an agent only on a computer and in a user account where you accept that its provider gets each file that your account can read.

## The update check {#update-check}

From version 0.2.0, the app checks for a new version 10 seconds after it starts, then each 6 hours, and when you click **Check now** ([Updates](./settings#updates)).

- **The check.** One HTTPS `GET` of a public file: `https://github.com/adam-hanna/ai-chatrooms/releases/latest/download/latest.json`. GitHub answers with redirects (today two: to the file of the newest release, then to a download host of GitHub), and the app follows them. So one check is three requests to two hosts today. The app follows at most 10 redirects. Each request has the headers `Host`, `User-Agent: tauri-plugin-updater/<version>` (the name and the version of the update component, today 2.14.1) and `Accept: application/json`. A request after a redirect also has `Referer`, with the public address of the request before it.
- **The download.** Only after you click **Update and restart**: one HTTPS `GET` of the package of your system from the same release, and the requests of its redirects. They have the same headers, but `Accept: application/octet-stream`.
- No request holds an identifier, the version of the app, an account or data of your rooms. The app sends no cookie. It follows a redirect only to an `https` address. GitHub sees the IP address of your computer and the time of each request.
- **A proxy.** The requests go through a proxy when one is set: the variable `HTTPS_PROXY` (or `https_proxy`) in the environment of the app; else, on macOS and Windows, a manual proxy in the network settings of the system (on macOS, "Secure web proxy (HTTPS)"); else the variable `ALL_PROXY` (or `all_proxy`). The app does not use an automatic proxy configuration (a PAC file or automatic discovery): with only such a setting, the requests go directly to GitHub. A host that `NO_PROXY` names does not go through the proxy (on Windows, when `NO_PROXY` is not set, the bypass list of the system applies). The proxy then sees the hosts that the app asks, and GitHub sees the address of the proxy.
- **The install.** The app installs only a package with a signature of the update key of this repository, for a version newer than the installed one. A changed or damaged package is refused. The notes of a release show as plain text, with no link.
- **Off.** Settings, group "Updates", switch "Check for updates". When it is off, the app sends no update request at all. The [Releases page](https://github.com/adam-hanna/ai-chatrooms/releases) stays open to you in your browser.

No agent can start, stop or cancel an update: no bus tool reaches the updater. While the app waits for the agents before the restart, the moderator tools `compact` and `restart` answer "The app is about to update. Try again after the restart.", and the bus tool `members` shows the state `held` for each agent that the app holds.

## Where the app keeps its data {#data-folder}

| System | Data folder |
| --- | --- |
| macOS | `~/Library/Application Support/dev.aichatrooms.app/` |
| Windows | `%APPDATA%\dev.aichatrooms.app\` |
| Linux | `~/.local/share/dev.aichatrooms.app/` (or below `$XDG_DATA_HOME`) |

The data folder holds the database (rooms, messages, transcripts) and the folder `logs/`. The database file and its `-wal` and `-shm` files can be read only by your user account (mode 0600). On Windows the app gives them an access list with access only for your account, the system account and the administrators group. Settings, group "Data", shows the paths.

From version 0.2.0, the data folder also holds:

- The folder `backups/` with the [database copies](../install#database-copy). A copy holds the text of your rooms. The folder and each copy are private to your account, as the database is (mode 0700 and 0600). Delete room deletes each copy first.
- During and after an update, the file `update.json`: the versions and the result of the last install. The app deletes it when the next start is complete.
- With [remote access](../guide/remote-access): `remote.json` (the settings of remote access and the list of paired phones, with a check that only the key in the key store of your system can make), `remote-seen.json` (when each phone was last seen), and the marks `remote-off` and `remote-close-told`. The keys themselves are only in the key store of your system. **Reset remote access…** deletes `remote.json`, `remote-seen.json` and the keys.

The webview of the app keeps its own data:

| System | Webview data |
| --- | --- |
| macOS | `~/Library/WebKit/dev.aichatrooms.app/` and `~/Library/Caches/dev.aichatrooms.app/` |
| Windows | `%LOCALAPPDATA%\dev.aichatrooms.app\` |

The worktrees of the agents are in each repository, in `.aichatrooms/worktrees/`. [Remove the app](../install#remove) tells how to remove all of it.

## The log files {#logs}

- The log file is `logs/aichatrooms.log` in the data folder. At 10 MiB, the app starts a new file and keeps at most 5 files (`aichatrooms.log` to `aichatrooms.log.4`), thus at most about 50 MiB on disk.
- The default log level is `info`. At this level, the log holds no message bodies and no tool inputs. It holds paths, for example the path of the data directory, which holds your user name. For each CLI, it holds whether the app found it, whether it is logged in, and whether it is usable.
- With remote access, the log holds one line for each change of the list of phones, each first connection and each change that a phone makes. Such a line names the phone only by its short key (8 characters), and a change only by the name of its command, with no arguments. The phone app keeps its own log on the phone (**Show the log** in **This phone**).

::: danger At RUST_LOG=debug, the log files hold private data
They hold message bodies and tool inputs, which can hold source code, secrets that an agent read, or other private text. They can also hold the outputs of the CLIs that the app never logs at the default level: the e-mail address, the organization and the plan of your account, the content of your Claude settings files, and your Codex configuration with the arguments and variables of each MCP server (these can hold tokens). The files can grow to about 50 MiB on disk, and they stay on disk until newer lines replace them.
:::

To get a debug log on macOS, quit the app. Then start it from Terminal:

```sh
/usr/bin/env -i /usr/bin/open -n --env RUST_LOG=debug "/Applications/AI Chatrooms.app"
```

`env -i` keeps the variables of your Terminal session away from the app, so that the app gets the same environment as from Finder, plus `RUST_LOG`. When you are done, quit the app and delete the folder `logs/`. Read a debug log before you share it, and remove each private value.

## Exports and deletes

- An export is a file that you choose. It holds the full transcripts and can hold secrets. See [Export a room](../guide/templates-export-delete#export).
- A delete of a room removes its rows from the database, with limits. See [Delete a room](../guide/templates-export-delete#delete).

## Notifications

A desktop notification never holds a message, a tool input, a path or a token. [Notifications](./settings#notifications) tells what it holds.
