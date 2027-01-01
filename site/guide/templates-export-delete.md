# Templates, export and delete

## Templates {#templates}

A template keeps the setup of a room, so that you can make the same room again. It holds the room name, the brief, the repository path, the base branch, the guardrails, the room switch [Full auto for every agent](./permissions#room-full-auto), the moderator and each agent with its form. The save of a template asks nothing about the switch: the confirmation comes at **Start** of the room.

- **Save a template.** Click **Save as template** in the New room wizard, or in the members panel of a room. Enter a template name. When a template with that name exists, the app asks before it replaces it.
- **Use a template.** Click **Templates** in the sidebar, or look at "Start from a template" at the top of the New room wizard. Click **Use**. The wizard fills the form from the template. Change what you want, then click **Start**.
- **Delete a template.** Click **Delete** next to the template in the list.

A template holds no message, no session and no transcript. When the repository path of a template does not exist, the wizard says so. Change the path; the other values of the form stay.

### Template files {#template-files}

You can keep a template in a file, for example in your repository, and start a room from it. The file is JSON, TOML or YAML. [The template file format](../reference/template-file) gives each field and a full example.

- **Start a room from a file.** Click **Import template…** under "Start from a template" (in the New room wizard, or in **Templates** in the sidebar). Select the file. The wizard fills the form from the file, and a note at the top names the file. Each field that the file does not give gets the value of a new room. Check each value, then click **Start**. The import starts nothing, saves no template and changes no setting.
- **Write a template to a file.** Click **Export template…** next to the template in the list. Choose the file name in the save panel. The extension (`.toml`, `.yaml`, `.yml` or `.json`) selects the encoding. The app writes the file so that only your user account can read it, as an export of a room. When the write fails, no partial file stays.

When the file gives no repository path, the wizard asks for it. A relative path is relative to the folder of the file. A network path is refused, and the app does not open the path of a file until you click **Check**, **Start** or **Save as template**, or leave the path field. When you export into the repository folder, the file gets a relative path, so it works in each clone. Else the file has no repository path.

A template file never holds the trust of a repository, an "Always allow" rule, the setting "Use my API key" or an adopted session. When the file turns on Full auto, the wizard asks you again at **Start**, as for each room.

The phone app does not import or export template files.

## Export a room {#export}

Use **Export** in the room header, or **Export room…** in Settings, group "Data". Select Markdown or JSON, and click **Export…**. The app then opens a save panel, and you choose the file there. The app writes the file so that only your user account can read it (mode 0600; on Windows an access list for your account, the system account and the administrators group). When the write fails, no partial file stays.

::: warning
**The export holds the full transcripts of the agents and the prompt of each agent: file contents, command output, paths and branch names. It also holds each message and the reason of each gate decision, also those that other agents could not read: a message that waits or that was refused, and a decision notice. It can hold secrets, for example keys in a file that an agent read. Check it before you share it.**
:::

An export holds:

- the room and its settings,
- the members, with the prompt of each agent,
- each message with its routing state, each decision and each room event,
- the transcript of each agent: each turn with its input, the text of the agent, the summary of its thinking, each tool call with its input, each tool result, each error, each permission answer and each urgent message.

Each gate decision shows next to its message, with the moderator or you as the decider, the action, the members that got the message, the reason and the number of the decision notice. So you can follow a refused or redirected message in the file with no app. The file format has version 2. A room of an earlier version exports with its rows as they are stored.

An export never holds a member token, a session ID, an environment variable, or the input of a permission request in the approvals tray (the tool call in the transcript holds the same tool input).

## Delete a room {#delete}

You can delete a room only when it is closed. Click **Close** in the room header first, then **Delete room**. The confirmation lists what the delete does not remove.

The delete removes the messages, the transcripts, the approvals (also the "Always allow" rules of its agents) and the other rows of the room from the database. Before that, it deletes each [database copy](../install#database-copy), because a copy holds the text of the room. You then cannot go back to an earlier version of the app with a copy. When a copy cannot be deleted, the room is not deleted. The app also tries to remove the scratch folder of each agent; when that fails, the folder stays and the log tells it. SQLite writes zeros over the deleted content, and the app then empties the `-wal` file of the database. This step is best effort: when a read runs at the same time, old copies stay in the `-wal` file until a later checkpoint, at the latest at the next normal quit of the app (after a crash of the app, at the next normal quit after a new start). The delete does not remove:

- the worktrees of the agents and their branches (they stay on disk; [Remove the app](../install#remove) tells how to remove them),
- the files that you exported,
- backups of the data folder (for example Time Machine), and copies that the file system keeps after an overwrite,
- the log files (at `RUST_LOG=debug` they hold message bodies and tool inputs),
- the session files of the CLIs (`~/.claude`, `~/.codex`), which the app never writes.
