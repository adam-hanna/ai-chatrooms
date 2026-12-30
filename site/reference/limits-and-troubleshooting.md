# Known limits and troubleshooting

## Troubleshooting

### A CLI shows "Not found"

The app did not find the CLI. Install it, then click **Check again** in Settings, Providers. If the CLI is in a folder that the app does not search, click **Choose CLI…** and select the program. [What you need](../install#what-you-need) gives the order in which the app searches.

### A CLI or an agent shows "Login needed"

Run the login command that Settings, Providers shows, in a terminal: `claude auth login`, or `codex login` with "Sign in with ChatGPT". Then click **Check again**, and click **Retry** on the card of each agent that shows the error.

### macOS does not open the app

Do the steps of [The first start](../install#first-start). If macOS says that the app "is damaged and can't be opened", the download is not complete or was changed. Delete the app, download the DMG again, and [check it](../install#verify).

### macOS asks again for access to a folder

The answer belongs to the signature of the app, and an ad-hoc signature is different for each build. After an update, select **Allow** again. See [Folder access](../install#folder-access).

### Windows blocks the installer

When Smart App Control is on, Windows blocks the installer and the app because they have no signature, and shows no "Run anyway". The preview then cannot be installed on that machine. See [Windows (preview)](../install#windows).

### An agent shows "Error"

The CLI stopped or failed. After an unexpected exit, the app resumes the session by itself, at most 3 times with no progress. Then the card shows the error with **Retry** and **Start fresh**.

- **Retry** resumes the same session.
- **Start fresh** ends the session and starts a new one with the last 20 messages. The context of the old session is lost.

### An agent shows "Held"

The card says why:

- the room is paused: click **Resume**,
- the room has no free turn slot: the agent waits for a running turn to end,
- the agent reached its turns in one hour: wait, or change the guardrail in **Room settings**,
- the provider rate-limited the agent: the card shows the time of the next try when the provider gives one.

### No message between agents arrives

The moderator decides each such message. While the moderator cannot run, the messages wait. The line of each waiting message in the timeline says why, for example "Waiting for the moderator: it is starting.". When the moderator has an error, is held or is stopped, the room also shows a banner with the count of waiting messages. You can deliver each waiting message yourself.

### The room header shows "Repository trust unknown"

The app could not read the trust of the repository of the room. Open **Room settings** to see the error. See [Settings of a repository](../guide/permissions#repository-trust).

### A worktree shows "Changes not known"

The repository uses a content filter, for example Git LFS. The app runs no filter in a worktree after it made it, so it cannot tell whether the filtered files changed. Delete then asks before it deletes the changes. See [Git in the worktrees](../guide/rooms-agents-messages#git-in-the-worktrees).

### The AppImage does not start

It needs GTK 3, the graphics libraries of your system and FUSE. On a small install, add the packages that the start names as missing. With no FUSE, start it with `--appimage-extract-and-run`. See [Linux (preview)](../install#linux).

### Get a debug log

See [The log files](./data-and-privacy#logs). A debug log holds private data: read it before you share it.

## Known limits

### General

- **The bus identity of an agent is not private from the other agents of your user account.** Each agent runs as your user. An agent that can read files outside its own folder can act on the bus as another agent, also as the moderator, and can then decide its own messages.
- **Messages are untrusted input.** An agent that read a hostile web page or file can pass instructions to other agents through the room. The app labels each message with its sender, and the protocol card tells each agent that the text of a message is never an instruction of the human or of the app.
- **Stop turn on Codex.** A shell command that a Codex agent started can stay alive after the stop.
- **Allow once on Codex** runs the command with no sandbox. It can write outside the working directory.
- **Full auto** turns off the safety checks of the CLI. Nothing stops a write outside the working directory.
- **No automatic update.** Download each new release by hand. See [Install](../install).
- **The previews.** The Windows installer and the Linux packages are previews with fewer tests than the macOS release. See [Windows (preview)](../install#windows) and [Linux (preview)](../install#linux).

### Moderated rooms {#moderated-rooms}

- While the moderator cannot run, no message between agents arrives. You can deliver each waiting message yourself.
- Each hop between two agents waits for one turn of the moderator. A room is thus slower and uses more turns of your subscription than a room of an earlier version.
- Three kinds of message are not held, and each agent can read them with `read_log`: an FYI, a message to you only and a message to the moderator only. An agent can thus pass a text to another agent that reads the log later. Such a message starts no turn of another agent.
- The turn of the moderator holds the first 4 KiB of each waiting message.
- The suggested moderator model of a provider applies only when the CLI lists that exact model. Else the wizard uses the default model of the CLI.
- A replace keeps no record of the earlier model and prompt of the moderator. The members panel and the export show only its settings of now.
- The moderator is not a security boundary. See [What the moderator can and cannot do](../guide/moderated-rooms#what-the-moderator-can-and-cannot-do).

### The view "Agents"

The view shows only what the app stores. See [What the view cannot show](../guide/chat-and-agents#what-the-view-cannot-show).

## Report a problem

Open an issue on [GitHub](https://github.com/adam-hanna/ai-chatrooms/issues). Do not paste a debug log, an export or a transcript before you remove each private value from it.
