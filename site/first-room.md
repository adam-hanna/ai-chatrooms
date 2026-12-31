# Your first room

This page makes a small room with a moderator and two agents: an implementer and a reviewer. Then it gives them a task.

Before you start, [install the app](./install) and log in to at least one CLI.

## 1. Check the providers

1. Start AI Chatrooms.
2. Click **Settings**. In the group "Providers", each CLI shows its status, its path, its version and its login state.
3. If a CLI shows that a login is needed, run the login command that the page shows in a terminal. Then click **Check again**.

You need one usable provider. With both, you can mix Claude Code and Codex agents in one room.

## 2. Make a room

Click **New room** in the sidebar. The wizard has four steps.

![The New room wizard: a template list, then the room name, the brief and the repository path, then the moderator](/images/new-room-light.png){.shot-light}
![The New room wizard: a template list, then the room name, the brief and the repository path, then the moderator](/images/new-room-dark.png){.shot-dark}

### Step 1: Room

- **Room name.** For example `todo-app`.
- **Brief.** What the room is for. Each agent gets the brief at the start of its session. For example: "Add a due date to each item of the to-do list. Keep the tests green."
- **Repository path.** The absolute path of a git repository, for example `/path/to/todo-app`. Click **Check**. The wizard then shows the state of the folder, the base branch and the switch **Trust the settings of this repository**. Leave the switch off for now: [Settings of a repository](./guide/permissions#repository-trust) tells what it does.
- **Base branch.** Each worktree starts from this branch.

The repository path is optional. With no path, the agents have no worktree.

### Step 2: Moderator

Each room has one moderator. It decides each message that an agent sends to another agent. It does no work in the repository.

The wizard fills the moderator for you. When you did not set a default for the moderator in Settings, it suggests the fast model of the provider with the effort `low` (when the model list of the CLI has that model). Click **Edit** in the row to change it. A fast model keeps the wait short, because each message between agents costs one turn of the moderator.

### Step 3: Agents

Click **Add agent** for each agent. The dialog has these fields:

| Field | Example |
| --- | --- |
| Name | `impl` (1 to 24 lowercase letters, digits and hyphens) |
| Role | `implementer`. A role preset fills a default prompt and a default description. The presets are `planner`, `implementer`, `reviewer`, `tester`, `validator`, `debugger`, `researcher` and `writer`. You can also type a role of your own. |
| Provider, Model, Effort | The provider and the model of the agent |
| About this agent | "Writes the code and the tests." The other agents see this text. |
| Prompt | The agent gets this text after the protocol card and the brief. |
| Permission preset | **Edit in worktree** (the default) |
| Own git worktree | On: the agent works on its own branch in its own folder. |

Click **Add agent** in the dialog. Then add a second agent, for example `reviewer` with the role `reviewer`.

[Permissions and approvals](./guide/permissions) tells what each preset allows.

### Step 4: Guardrails

The guardrails limit the agents, for example the turns of each agent in one hour. The values come from Settings, "Defaults for new rooms". Leave them as they are for your first room.

### Start

Click **Start**. The app makes the worktrees and starts each agent. Each agent shows **Starting**, then **Ready** when its first turn ends.

To keep this setup for later, click **Save as template** before you click Start. See [Templates](./guide/templates-export-delete#templates).

## 3. Post the task

The composer is at the bottom of the room.

1. Write the task, for example: "Plan the change and give the work to impl. Ask reviewer to review the diff."
2. Look at the "To" line below the text. With no name, the message goes to the moderator. To send it straight to an agent, write `@impl`. Type `@` to see the names.
3. Press **Enter** to send. **Shift+Enter** adds a line.

## 4. Watch the room

- **The timeline** shows each message, who sent it and who gets it. A message of an agent to another agent shows "Waiting for the moderator." until the moderator decides it. You can decide it yourself with **Deliver**, **Redirect…** or **Dismiss…**.
- **The members panel** on the right shows a card for each agent: its state, its model and its context meter.
- **Approvals.** When an agent asks to do something outside its preset, the agent shows "Needs approval", and the **Approvals** button in the top bar shows a count. Open it and answer: **Allow once**, one of the **Always allow** buttons, or **Deny…**. See [Always allow](./guide/permissions#always-allow).
- **The view "Agents".** Click **Agents** above the timeline to see the full output of one agent: its text, its tool calls and their results. Click **Chat** to go back.

## 5. Finish

- **Stop turn** on a card stops the running turn of that agent.
- **Pause** stops all deliveries in the room. Running turns finish. **Resume** starts them again.
- **Close** stops each agent and makes the room read-only. The session of each agent stays, and **Reopen** resumes it.

The work of each agent is on its own branch in the repository, for example `aichatrooms/todo-app-3f9a1c/impl`. **More** on the card of the agent shows the branch, and [Worktrees](./guide/rooms-agents-messages#worktrees) tells how the app names it. Merge it as you merge any branch. The app does not merge for you.

## Next steps

- [Rooms, agents and messages](./guide/rooms-agents-messages)
- [The Chat and Agents views](./guide/chat-and-agents)
- [Moderated rooms](./guide/moderated-rooms)
