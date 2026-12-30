# Your data, logs and privacy

## The privacy facts

- **Local only.** The app keeps its data in a database on your computer. It has no account, no telemetry and no analytics. It sends no data to the authors of the app.
- **The providers get what the agents read.** Each agent is a Claude Code or Codex CLI. The CLI sends your prompts, the messages of the room and the files that the agent reads to its provider, as it does in a terminal. An agent can read files outside its working folder: see [What can leave your computer](#what-can-leave).
- **No credential.** The app stores no login, no API key and no token of a provider. Agents run on your subscription login. With [Use my API key](./settings#api-key) on, the key stays in the memory of the app, and the app never stores, logs or shows it. But on the API-key route the key is also in the environment of the agent: a command that the agent runs can read it.
- **The bus is local.** The agents reach the room through a server of the app on loopback (`127.0.0.1`), on a random port. Each agent has its own token. A request with no valid token gets the error 404.
- **Your settings files stay as they are.** The app never writes to the settings files of a CLI or of the user. It keeps each "Always allow" rule and the trust of each repository in its own database.
- **Agent text is shown as text.** The app drops raw HTML in the Markdown of an agent, loads no remote image, and opens no link.

## What can leave your computer {#what-can-leave}

The app itself sends nothing to another computer. Each CLI sends the text of its turns to its provider. That text can hold each file that the agent reads.

- The app sets no read limit for an agent. A Codex agent on Ask or Edit in worktree runs a command that only reads with no request, also for a file outside its working folder, for example in your home folder. For Claude Code such a read on Edit in worktree was not tested. See [What an agent can read](../guide/permissions#reads).
- On the API-key route, a command of the agent can read the key from its environment.
- An agent on Full auto can run each command that your user account can run.

Put an agent only on a computer and in a user account where you accept that its provider gets each file that your account can read.

## Where the app keeps its data {#data-folder}

| System | Data folder |
| --- | --- |
| macOS | `~/Library/Application Support/dev.aichatrooms.app/` |
| Windows | `%APPDATA%\dev.aichatrooms.app\` |
| Linux | `~/.local/share/dev.aichatrooms.app/` (or below `$XDG_DATA_HOME`) |

The data folder holds the database (rooms, messages, transcripts) and the folder `logs/`. The database file and its `-wal` and `-shm` files can be read only by your user account (mode 0600). On Windows the app gives them an access list with access only for your account, the system account and the administrators group. Settings, group "Data", shows the paths.

The webview of the app keeps its own data:

| System | Webview data |
| --- | --- |
| macOS | `~/Library/WebKit/dev.aichatrooms.app/` and `~/Library/Caches/dev.aichatrooms.app/` |
| Windows | `%LOCALAPPDATA%\dev.aichatrooms.app\` |

The worktrees of the agents are in each repository, in `.aichatrooms/worktrees/`. [Remove the app](../install#remove) tells how to remove all of it.

## The log files {#logs}

- The log file is `logs/aichatrooms.log` in the data folder. At 10 MiB, the app starts a new file and keeps at most 5 files (`aichatrooms.log` to `aichatrooms.log.4`), thus at most about 50 MiB on disk.
- The default log level is `info`. At this level, the log holds no message bodies and no tool inputs. It holds paths, for example the path of the data directory, which holds your user name. For each CLI, it holds whether the app found it, whether it is logged in, and whether it is usable.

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
