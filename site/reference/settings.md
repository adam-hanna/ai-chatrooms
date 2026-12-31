# Settings

Click **Settings** in the top bar to see and change these groups. A change of a default changes no agent and no room that exists.

## Providers {#providers}

For each CLI, the group shows:

- its status, the path and how the app found it, and the version,
- the login state, with the login command,
- the route of the next agent: subscription or API key.

The app warns when it was not tested with the version of a CLI. The CLI stays usable.

- **Choose CLI…** opens a file panel, and the app uses the program that you choose. **Use automatic** removes your choice. A variable `AICHATROOMS_CLI_<NAME>` (for example in your shell profile) wins over your choice, and the path then shows "set by an environment variable".
- **Check again** checks each CLI again. Click it after you log in to a CLI in a terminal, or install or update a CLI. It spends no turn.

### Use my API key {#api-key}

**Use my API key when there is no subscription login** is off by default, for each provider.

- When you turn it on for a provider that has no subscription login, the agents of that provider use your API key. Each of their turns then costs money on your API account, not on your subscription. Before the setting goes on, the app asks you.
- Claude Code uses only `ANTHROPIC_API_KEY` from the environment of your login shell. A key that you export later needs a restart of the app.
- Codex uses only a key that you stored with `codex login --with-api-key`.
- The app never stores the key. The timeline tells you when an agent moves to the key.
- On the API-key route, the key is in the environment of the tools of the agent: a command that the agent runs can read it.
- The app uses the key only while the provider has no subscription login. With the setting on, an agent moves to the key by itself when your subscription login expires while the app runs (also when the app restarts the agent). So you pay with no action at that time.
- To stop, turn the setting off. From then on, no new turn starts on the key. An agent that runs a turn on the key stops its key process at the end of that turn. The agent then starts again on the subscription, or shows that the login is needed. When an agent does not confirm in time, the app tells you the count and the providers whose agents did not confirm.
- After you log in again with your subscription, the agents go back to the subscription at the next check: click **Check again**, or restart the app.

## Defaults for new agents {#agent-defaults}

- **Permission preset**, **When the context is full: agents**, **When the context is full: the moderator**, **Threshold (percent)** and **Own git worktree** of each new agent. The start values are Edit in worktree, Compact for agents, Restart with handoff for the moderator, 75%, and Own git worktree on. When you set Full auto as the default, the page shows a warning.
- **Provider, model and effort for each role preset**: one row each for planner, implementer, reviewer, tester, validator, debugger, researcher and writer. When you choose that role in the agent form (New room or Add agent), the form sets each of these fields that you did not change in it, and one line under the model says what it set. A model that the provider no longer offers gives the default model of the provider. A provider that cannot run an agent now is not set.
- **Moderator (each new room).** The first row sets the provider, the model and the effort of the moderator of each new room.

The preset and the worktree default do not apply to the moderator.

## Defaults for new rooms {#room-defaults}

The guardrails of a new room: the depth cap, the turns for each agent in one hour, the concurrent turns, the turn budget, the duplicate window, the time until a waiting message asks for you, the moderator turns in one hour and the waiting messages for each agent. [Guardrails](../guide/rooms-agents-messages#guardrails) tells what each one does.

The New room wizard starts with these values, and you can change them for one room. Each count limit (all but the duplicate window and the time limit) has a **No limit** box. See [Guardrails](../guide/rooms-agents-messages#guardrails).

## Notifications {#notifications}

Five toggles:

- an agent needs approval,
- an agent stops with an error,
- a guardrail holds a message, or a message waits for your decision,
- a room is quiet (off by default),
- an agent now uses your API key.

The app shows a notification only when its window is not in front, about 10 seconds after the event. A notification holds the room name and the kind of the event. For some kinds it also holds the name of one agent, a count of requests, agents or messages, or the names of the guardrails that held work. It never holds a message, a tool input, a path or a token.

**Send a test notification** sends one notification. If nothing shows, turn on notifications for the app in the notification settings of your system.

## Data {#data}

The path and the size of the database, the log folder, and **Show in file manager** for each. The button opens the file manager of your system: Finder on macOS, File Explorer on Windows, and the file manager of your desktop on Linux. **Export room…** exports a room: see [Export a room](../guide/templates-export-delete#export).

**Database copies** lists each copy that the app made before a new version changed the database, for example "Before the update to 0.2.1, made Dec 29, 2026 (4.0 MB). Version 0.2.0 opens this copy." **Delete…** asks first, then deletes each copy. With no copy, you cannot go back to the earlier version of the app with a copy. See [The database copy](../install#database-copy).

## Remote access {#remote-access}

From version 0.2.0. Off by default. The switch, **Pair a phone**, the list of paired phones with **Remove**, **Start at login**, **Keep the computer awake**, **Own relay** and **Reset remote access…**. [Remote access](../guide/remote-access#settings) tells what each one does, and [The phone app](../guide/phone) tells how to pair a phone.

On the phone, this group is **This phone**: see [This phone](../guide/phone#this-phone).

## Updates {#updates}

- The version of the app, and **Third-party notices**: see [Third-party notices](#third-party-notices).
- **Check for updates**, on by default. When it is off, the app sends no update request. The text under the switch says what a check sends: see [The update check](./data-and-privacy#update-check).
- **Check now**, with the time and the result of the last check.
- The new version, also a version that you skipped, with **Show update**. It opens the dialog of the update.

A build with no public key of the updater shows "Updates are not set up in this build." and sends no request. [Updates](../install#updates) tells what the app does at an update.

### Third-party notices {#third-party-notices}

The app contains code of other projects: the Rust crates of the program and the npm packages of the user interface. **Third-party notices** shows the name, the version and the licence of each one, and their licence texts. Each package of the app also holds this text as a file, `THIRD-PARTY-NOTICES.txt`:

- **macOS:** `AI Chatrooms.app/Contents/Resources/THIRD-PARTY-NOTICES.txt`.
- **Windows:** in the install folder, next to the app.
- **Linux:** `/usr/lib/AI Chatrooms/THIRD-PARTY-NOTICES.txt` for the Debian package, and the same path inside the AppImage.
- **The phone app** (from version 0.2.0): `assets/THIRD-PARTY-NOTICES.txt` in the `.apk`, and `Payload/AI Chatrooms.app/assets/THIRD-PARTY-NOTICES.txt` in the `.ipa`. On the phone, **This phone**, group **About**, has the same button **Third-party notices**. The file of the Android app also lists the Android libraries in the program, each under an open-source licence.

The AppImage also holds files of the system that built it (Ubuntu 22.04), for example the libraries of WebKitGTK, GTK and GLib. It holds the copyright file of each of these Ubuntu packages in `usr/share/doc/<package>/copyright`. Each licence text that a copyright file names in `/usr/share/common-licenses` (for example the GPL and the LGPL) is at the same path in the AppImage. Its notices thus have one more section: for each package, its version, its files, where the source of that exact version is, and the path of its copyright file in the AppImage. The section also names the tools that make the AppImage, with their licence texts, and repeats the texts of `usr/share/common-licenses`. Each release holds the source of the GPL and LGPL code of the AppImage next to it, in the file `AI-Chatrooms_<version>_AppImage-sources.tar`: the exact Ubuntu source packages of these libraries, and the source of the LGPL part of the AppImage runtime (libfuse). The section names the folder of each package in this file. The Launchpad page of each package is a second place to get its source. The Debian package uses the libraries of your system, so its notices do not have this section.
