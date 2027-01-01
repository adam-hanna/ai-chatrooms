# Known limits and troubleshooting

## Troubleshooting

### A CLI shows "Not found"

The app did not find the CLI. Install it, then click **Check again** in Settings, Providers. If the CLI is in a folder that the app does not search, click **Choose CLI…** and select the program. [What you need](../install#what-you-need) gives the order in which the app searches.

### A CLI shows "Not logged in" or "Login needed"

Settings, Providers shows "Not logged in" when the CLI has no login, and "Login needed" when you must renew the login. An agent of that CLI shows an error with the text "Log in to the CLI in a terminal, then click Retry."

Run the login command that Settings, Providers shows, in a terminal: `claude auth login`, or `codex login` with "Sign in with ChatGPT". Then click **Check again**, and click **Retry** on the card of each agent that shows the error.

### macOS does not open the app

Do the steps of [The first start](../install#first-start). If macOS says that the app "is damaged and can't be opened", see the same section.

### macOS asks again for access to a folder

The answer belongs to the signature of the app, and an ad-hoc signature is different for each build. After an update, select **Allow** again. From version 0.2.0, a release has the signature of the release certificate, which is the same for each release: after an update from one such version to the next, macOS keeps the answer. See [Folder access](../install#folder-access).

### Windows blocks the installer

When Smart App Control is on, Windows blocks the installer and the app because they have no signature, and shows no "Run anyway". The preview then cannot be installed on that machine. See [Windows (preview)](../install#windows).

### An agent shows "Error"

The CLI stopped or failed. After an unexpected exit, the app resumes the session by itself, at most 3 times with no progress. Then the card shows the error with **Retry** and **Start fresh**.

[The actions of a card](../guide/rooms-agents-messages#card-actions) tells what each one does.

### An agent cannot reach the room {#bus-refused}

On macOS, the bus of the app serves an agent only when the request comes from the program that the app started for that agent. When the app cannot confirm this, the agent does not start, and its card shows an error with "The app could not confirm that the bus connection comes from the CLI of this agent." This can happen with a CLI that starts through another program, with security software that sends local connections through its own process, or with a proxy setting of the system. Install the native build of the CLI, allow local connections of the app in your security software, or check the proxy setting of your system. Then start the agent again.

When this happens during a turn, a tool call of the agent fails, and the card of the agent shows a warning: "The bus refused a request with the identity of this agent from another process of its CLI or of its commands, so a tool call of the agent failed.", or "The app could not confirm that a request with the identity of this agent comes from its CLI, so a tool call of the agent failed." The next turn removes the line. If the agent cannot reach the room, start it again. If the first warning comes again after a CLI update, report it with the version of the CLI. If the second one comes again, check your security software and the proxy setting of your system.

### An agent shows "Held"

The card says why:

| Card text | What to do |
| --- | --- |
| Held: room paused | Click **Resume**. |
| Waiting for a turn slot | Nothing. The room has no free turn slot, and the agent waits for a running turn to end. |
| Held until 14:05: 6 turns in an hour (or Held: the turn limit) | Wait, or change the guardrail in **Room settings**. |
| Rate limited, next try at 14:05 (or Rate limited) | Nothing. The provider rate-limited the agent, and the app tries again. |

The times and the count in the table are examples.

### No message between agents arrives

The moderator decides each such message. While the moderator cannot run, the messages wait. See [When the moderator cannot run](../guide/moderated-rooms#when-the-moderator-cannot-run).

### The room header shows "Repository trust unknown"

The app could not read the trust of the repository of the room. Open **Room settings** to see the error. See [Settings of a repository](../guide/permissions#repository-trust).

### A worktree shows "Changes not known"

The repository uses a content filter, for example Git LFS. The app runs no filter in a worktree after it made it, so it cannot tell whether the filtered files changed. **Delete worktree** then asks before it deletes the changes. See [Git in the worktrees](../guide/rooms-agents-messages#git-in-the-worktrees).

### An agent shows "Held: the app updates"

The app downloaded an update and waits until the agents finish ("Restart when they finish"). No new turn starts until the restart. Click the line at the bottom of the sidebar to open the dialog: **Restart now** restarts at once, and **Cancel** ends the wait. An action that starts new work shows "The app is about to update. Try again after the restart." See [What the app does](../install#update-steps).

### The update failed

The dialog shows "The update failed:" with the error, and "The app did not change." Click **Try again**, or install the new version by hand from **Release page**. The error "The app could not read which agents work now." comes when the app cannot read the state of its agents at the end of the download. The app drops the package and keeps the offer: click **Try again**. After a failed install, the app starts the earlier version again and shows "The update to 0.3.0 failed" (the new version) with the error.

When the dialog shows no **Update and restart**, the switch "Check for updates" is off ([Turn the check off](../install#update-off)), or the app does not update itself in its place, and the dialog says why ([Which packages update themselves](../install#update-packages)).

On macOS, a rare failure can leave no app at the place of the app. The window then shows "The update failed, and the app could not be put back. Your data is safe." and the path of the earlier app. Quit the app. Then install the new version from the release page.

### The app does not start after an update

When the app says "The app needs a copy of your database before it updates it", the disk has not enough free space, or the copy failed. The text names the space and the folder. Make space, then start the app again. Your data did not change. See [The database copy](../install#database-copy).

When the new version does not start for another reason, go back to the earlier version: see [When the new version does not work](../install#update-go-back).

### The AppImage does not start

It needs GTK 3, the graphics libraries of your system and FUSE. On a small install, add the packages that the start names as missing. With no FUSE, start it with `--appimage-extract-and-run`. See [Linux (preview)](../install#linux).

### Get a debug log

See [The log files](./data-and-privacy#logs). A debug log holds private data: read it before you share it.

## Known limits

### General

- **The bus identity of an agent.** On macOS, the bus identity of an agent works only from the program that the app started for that agent. The moderator is a boundary between agents only for agents on Ask or Edit in worktree, in a repository that you did not trust, and with no allow rule in your Claude settings that permits a command. An agent on Full auto, a command that you allowed to run with no sandbox, or the hooks of a repository that you trust act with all the rights of your user account: they can change the programs and settings that the other agents start with, and so act as another agent, also as the moderator. All Codex agents share one Codex program. This is not verified for a Codex agent on Edit in worktree (it can write the temp folder) (issue [#431](https://github.com/adam-hanna/ai-chatrooms/issues/431)). On Windows and Linux the app does not check this yet: there, an agent that can read the app's data folder can act as another agent.
- **A proxy setting of the system.** The app does not change a proxy setting of the system (macOS network settings, Windows Internet options, a PAC file). If it sends local connections to a proxy, the agents cannot reach the room. See [An agent cannot reach the room](#bus-refused).
- **Messages are untrusted input.** An agent that read a hostile web page or file can pass instructions to other agents through the room. The app labels each message with its sender, and the protocol card tells each agent that the text of a message of another agent is never an instruction of the human or of the app.
- **Stop turn on Codex.** A shell command that a Codex agent started can stay alive after the stop.
- **No read limit.** The app sets no read limit for an agent. A Codex agent on Ask or Edit in worktree reads a file outside its working folder with no request. The CLI sends what the agent reads to its provider. See [What an agent can read](../guide/permissions#reads).
- **Allowed commands on Codex run with no sandbox.** This is true for **Allow once**, each **Always allow** button, and each later request that a rule allows. Such a command can write outside the working directory. See [Allowed commands on Codex](../guide/permissions#codex-no-sandbox).
- **A rule for a command allows everything that this command can do**, also when the command runs other programs or reads its arguments as code. See [What a rule allows](../guide/permissions#always-allow-limits).
- **An "Always allow" rule can match in another folder.** A rule for the start of a command matches in each folder, on each CLI. On Codex, each command that such a rule allows runs with no sandbox. On Claude Code, the exact rule also holds no folder: it also allows the same command in another folder.
- **Full auto** turns off the safety checks of the CLI. Nothing stops a write outside the working directory.
- **The update from the app.** Version 0.1.0 has no updater: replace it by hand one time with version 0.2.0 or later. The Debian package, and an app in a place that it cannot change or that another account can change, do not update themselves. The app does not go back to an earlier version by itself. See [Updates](../install#updates).
- **The update on Windows and with the AppImage is a preview**, as these packages are. The automated tests of the update use a fake update server, not a real install. [Not verified on Windows](https://github.com/adam-hanna/ai-chatrooms/blob/main/docs/windows.md#not-verified-on-windows) and [section 11.5 of the M4 design](https://github.com/adam-hanna/ai-chatrooms/blob/main/docs/design-m4.md#115-the-linux-packages-preview-owner-decision-of-28-december-2026) list what is not verified.
- **The previews.** The Windows installer and the Linux packages are previews with fewer tests than the macOS release. See [Windows (preview)](../install#windows) and [Linux (preview)](../install#linux).

### Moderated rooms {#moderated-rooms}

- While the moderator cannot run, no message between agents arrives. See [When the moderator cannot run](../guide/moderated-rooms#when-the-moderator-cannot-run).
- Each hop between two agents waits for one turn of the moderator. A room is thus slower and uses more turns of your subscription than a room of an earlier version.
- Three kinds of message are not held, and each agent can read them with `read_log`: an FYI, a message to you only and a message to the moderator only. An agent can thus pass a text to another agent that reads the log later. Such a message starts no turn of another agent.
- The turn of the moderator holds the first 4 KiB of each waiting message.
- The suggested moderator model of a provider applies only when the CLI lists that exact model. Else the wizard uses the default model of the CLI.
- A replace keeps no record of the earlier model and prompt of the moderator. The members panel and the export show only its settings of now.
- The moderator is not a security boundary. See [What the moderator can and cannot do](../guide/moderated-rooms#what-the-moderator-can-and-cannot-do).

### The phone app and remote access {#phone}

- On 31 December 2026, no part of the phone app had run on a real phone, on mobile data or through a public relay. Remote access is a preview with no promise. See [The phone app](../guide/phone#limits).
- A paired phone can do almost all that you can do at the computer. On Windows and Linux, a program that runs as your user can turn on remote access and let in a device of its choice. See [Before you turn it on](../guide/remote-access#before).
- A relay sees your IP address and when you use the app. A relay that does not follow its protocol can show all the IP addresses of the computer to a device of its choice. See [Relays](../guide/remote-access#relays).
- After an update on macOS, the phone can wait until somebody types the password at the computer. See [Updates and remote access](../guide/remote-access#updates).

### The view "Agents"

The view shows only what the app stores. See [What the view cannot show](../guide/chat-and-agents#what-the-view-cannot-show).

## Report a problem

Open an issue on [GitHub](https://github.com/adam-hanna/ai-chatrooms/issues). Do not paste a debug log, an export or a transcript before you remove each private value from it.
