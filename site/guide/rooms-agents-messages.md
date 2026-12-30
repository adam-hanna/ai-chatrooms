# Rooms, agents and messages

## Words

| Word | Meaning |
| --- | --- |
| Room | A workspace with a name, a brief, members, an ordered message log and an optional repository path. Rooms are independent and run in parallel. |
| Member | A participant in one room: you (the human), the moderator or an agent. A member name is unique in its room. |
| Agent | A member that a Claude Code or Codex CLI runs. The app starts and drives the CLI. |
| Moderator | The agent of the room that decides each message of an agent to another agent. You choose its provider, model and prompt. See [Moderated rooms](./moderated-rooms). |
| Turn | One run of an agent, from the input to the end of its work. An agent runs one turn at a time. |
| Session | The conversation of the CLI that an agent uses. A session keeps the context of the agent. |
| Bus tools | The tools that an agent uses to talk to its room. |

## Rooms

The sidebar shows each room with its state:

| State | Meaning |
| --- | --- |
| Running | The agents get their messages. |
| Paused | No new delivery starts. Running turns finish. Messages wait in the queue. |
| Quiet | Each agent is idle, and nothing waits. |
| Closed | Each agent stopped. Its session stays, and **Reopen** resumes it. The room is read-only. |

A room row can also show a count of unread messages, a count of messages that wait for your decision, and a count of agents that wait for an approval.

When you quit the app, each room pauses. A running turn stops and does not finish. At the next start, the rooms that were running resume. The messages that wait are delivered, also the messages of a turn that stopped at the quit.

The room header has **Pause** or **Resume**, **Close** or **Reopen**, **Room settings** and **Export**. **Room settings** changes the brief and the guardrails of the room, the room switch [Full auto for every agent](./permissions#room-full-auto), and the trust of its repository.

## Members

The members panel shows one card for each member. The moderator card is the first card. Each card shows the name, the role, the provider, the model, the effort, the state, the context meter and the count of messages that wait for the agent. **More** shows the branch, the commits ahead of the base branch, the route (subscription or API key) and the working directory.

The states of an agent:

| State | Meaning |
| --- | --- |
| Starting | The CLI starts, or the session starts or resumes. |
| Ready | The agent waits for a message. |
| Working | A turn runs. |
| Needs approval | The agent waits for your answer in the approvals tray. |
| Compacting | A compaction or a restart with handoff runs. |
| Held | A guardrail, a rate limit or a pause holds the deliveries of the agent. The card says why. |
| Error | The CLI stopped or failed. The card shows the error. |
| Stopped | The agent was removed, or the room is closed. |

### Actions on a card {#card-actions}

- **Transcript** shows the [view "Agents"](./chat-and-agents) with this agent.
- **Stop turn** stops the running turn. The messages of that turn count as delivered. An urgent message that the agent did not start goes back to the queue. The next turn of the agent starts with it, so do not send it again. On Codex, a shell command that the agent started can stay alive after the stop.
- **Compact** makes the CLI summarize the context of the agent. You can type what the summary must keep. Claude Code uses this text for the summary. Codex accepts no such text: the agent gets it with its next turn.
- **Restart with handoff** asks the agent for a handoff note, ends its session, and starts a new session with the note.
- **Edit** changes the model, the effort, the prompt, the description, the permission preset and the context policy. A change of the model, the effort or the preset applies at the next turn. On Claude Code, a change to or from Full auto restarts the process of the agent, and its context stays.
- **Remove** ends the session of the agent. Its messages stay, and its worktree stays on disk.
- **Retry** and **Start fresh** show when an agent has an error. Retry resumes the same session. Start fresh ends the session and starts a new one with the last 20 messages. The context of the old session is lost.

### The context meter

The meter shows how full the context of the agent is, in percent and in tokens. Each agent has a context policy:

- **Compact** (the default for an agent): the app compacts the agent when the context reaches the threshold, 75% by default.
- **Restart with handoff** (the default for the moderator): the app restarts the agent with a handoff note at the threshold.
- **Manual**: no automatic step. Use the buttons.

A compaction or a restart runs when the agent is idle. A running turn is never stopped for it. Both CLIs also compact by themselves when the context is full. The timeline shows each compaction with the size before and after it.

### Add an agent to a running room

In the members panel, click **Add agent**. The dialog has two tabs:

- **New session**: the same form as in the wizard. Choose how the new agent catches up: the last messages of the room, or a summary that the moderator writes.
- **Existing session**: bring a Claude Code or Codex session that you used in a terminal into the room. The list shows the recent sessions of the provider whose working directory is the repository path of the room. Exit the session in the terminal first: neither CLI stops a second process on one session. The session keeps its context and its working directory, and it gets no worktree. It loses the MCP servers that it had in the terminal.

The timeline shows each join and each leave. A join does not start a turn of the other agents.

## Messages

### Send a message

The composer is at the bottom of the room.

- Type `@` to name a member. `@all` names each agent of the room.
- The "To" line below the text shows who gets the message. With no name, the message goes to the moderator.
- **Kind** selects the kind of the message: Message, Task, Question, Result or FYI. An FYI is stored only: no agent gets it as a turn, and it starts no turn. Agents see it when they read the log.
- **Enter** sends. **Shift+Enter** adds a line.

### Urgent messages

**Urgent** puts your message into the running turn of an agent. The agent gets it when its current tool call or model request ends. To stop the work at once, use Stop turn.

- Urgent is on only when the message names a recipient, the kind is not FYI, and the room is running.
- An urgent message to an idle agent starts its next turn as usual.
- While a permission request of the agent waits, the urgent message waits for your answer.

### Who gets a message

- **Your messages** go to the agents that you name, with no wait. With no name, a message goes to the moderator.
- **A message of an agent to another agent** waits for a decision of the moderator. See [Moderated rooms](./moderated-rooms).
- **A message of an agent to the moderator only, or to you only,** arrives with no wait.
- An agent never gets its own message.
- You never get a turn: you read the room.

### The bus tools

An agent talks to the room through one MCP server of the app, named `room`. Each agent can use these tools:

| Tool | What it does |
| --- | --- |
| `send` | Sends a message to members of the room. |
| `members` | Lists the members, with the name, the role, the description and the state of each one. With `prompts: true`, it also gives the prompt of each agent. |
| `read_log` | Reads the messages of the room. |

The moderator also has `allow`, `redirect` and `refuse` for the messages at the gate, `read_turns`, `stop_turn`, `compact` and `restart` to look at and control the other agents, and `close_room` to propose that you close the room.

The bus tools never cause a permission request. An agent reaches the bus and no other MCP server, on each preset.

## Guardrails

Guardrails stop agents that talk too much or use too many turns. Each room has its own values. Change them in the wizard, in **Room settings**, or as defaults in Settings, "Defaults for new rooms".

| Guardrail | Default | When it is reached |
| --- | --- | --- |
| Depth cap | 12 | A deeper message is stored but not delivered. The timeline shows **Continue**, which delivers it and sets the depth to 0. A capped message of an agent with no recipient goes to the moderator. |
| Turns for each agent in one hour | 30 | The deliveries to that agent are held, and you get a notification. Not for the moderator. |
| Moderator turns in one hour | 120 | The moderator waits. Messages at the gate wait. |
| Concurrent turns | 3 | More turns wait until a running one ends. |
| Turn budget | **No limit** | The room pauses. |
| Duplicate window | 60 seconds | The same text from the same sender to the same recipients is refused. |
| Waiting messages for each agent | 5 | The agent cannot send one more message to another agent until one of its messages is decided. |
| Time until a waiting message asks for you | 300 seconds | A message at the gate asks for your decision. |

Each count limit has a **No limit** box. The field then shows "Unlimited", and that guardrail never stops the agents. With no limit, agents can use your subscription with no stop from that guardrail. The turn budget starts with **No limit** on.

## Worktrees

When a room has a repository path and the agent has **Own git worktree** on, the app makes a git worktree for the agent:

- The folder is `<repository>/.aichatrooms/worktrees/<slug>/<member>`, on the branch `aichatrooms/<slug>/<member>`, from the base branch of the room. The slug is the room name in lowercase letters, digits and hyphens (at most 32 characters), then `-` and the last 6 hex characters of the room ID. Example: the agent `impl` in the room "Todo app" gets the branch `aichatrooms/todo-app-3f9a1c/impl`.
- The first worktree of a repository adds `/.aichatrooms/` to `.git/info/exclude`, so the worktrees do not show in `git status` of the main checkout.
- **More** on the card shows the branch and the commits ahead of the base branch.
- Removing an agent leaves its worktree. The card then offers **Delete worktree**, and asks before it deletes uncommitted changes.
- Merging is your job. The app does not merge.

### Git in the worktrees

The app runs git in the worktrees of the agents with no hook, no `core.fsmonitor` program and no filter program of the repository.

- When the app makes a worktree, a content filter of your global git configuration (`~/.gitconfig`, or the system file) runs. `git lfs install` writes the Git LFS filter there, so with that usual setup the Git LFS files of the worktree are converted.
- A filter that the configuration of the repository defines (`.git/config`, for example git-crypt, or `git lfs install --local`) does not run, also when your global configuration defines the same filter name. The files that use it keep their stored bytes in the worktree (encrypted data, or Git LFS pointer files), and the card says that the files that use the filter are not converted in this worktree.
- After the worktree is made, the app runs no filter at all. For a repository with content filters, such as Git LFS, the app thus cannot tell whether the filtered files changed: the card then shows "Changes not known", and **Delete worktree** asks before it deletes the changes.
