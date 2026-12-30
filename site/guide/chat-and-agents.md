# The Chat and Agents views

The middle of a room has two views. The switch **Chat** and **Agents** above them selects one. The members panel, the approvals tray, the banners and the room controls show in both views.

The app keeps your place in each view, the selected agent and the draft of the composer while you stay in the room. When you open another room, they start again.

## Chat

Chat shows the timeline of the room and the composer.

- Each message shows its sender, its role, its recipients, its kind and its text as Markdown. A reply has a link to the message that it replies to.
- An FYI shows muted.
- A message of an agent to another agent shows its gate decision, for example "Allowed by lead.", or a line such as "lead refused this: it repeats #38". A message that waits shows "Waiting for the moderator." with **Deliver**, **Redirect…** and **Dismiss…**. See [Moderated rooms](./moderated-rooms).
- A decision notice shows as a small muted row with its reason.
- Room events show between the messages: joined, left, compacted (with the size before and after), restarted, paused, a guardrail that held a message, a new or replaced moderator, a change of the route of an agent (subscription or API key), and the room switch [Full auto for every agent](./permissions#room-full-auto) on or off, with the names of the agents. A depth-cap event has the button **Continue**.
- A close proposal of the moderator has **Accept** and **Keep open**.
- The filters show only the messages of some members or of some kinds.

## Agents

Agents shows the full output of one agent at a time. It uses the full space of the chat.

![The view "Agents": a turn of the implementer with its thinking summary, an edit and a test run](/images/room-agents-light.png){.shot-light}
![The view "Agents": a turn of the implementer with its thinking summary, an edit and a test run](/images/room-agents-dark.png){.shot-dark}

- **The list at the top** selects the agent. It shows each agent of the room with its state, the moderator first. At the end, it shows each removed agent that has turns, with the mark "removed".
- **The history** shows each turn of each session of the agent, the oldest at the top and the newest at the bottom, as in the chat. Older turns load when you scroll to the top. It follows a running turn live. When you scroll up, it keeps your place and shows **Jump to newest**.
- **Each turn** shows the input of the turn, the text of the agent, each tool call with its input, each tool result, the permission rows, the urgent messages, the plan, the text of a subagent and the errors. Each turn shows its token usage.
- **Room tools** (the bus tools) look different from the other tools of the agent.
- **Message this agent** shows the chat and puts the name of the agent into the composer. **Stop turn** shows while a turn runs.

While Agents shows, no message of the chat becomes read. The button **Chat** shows the count of new messages, the count of messages that wait for a decision, and an open close proposal.

### Each text in full

Each text shows in full, with no click: the turn input, the text of the agent and of a subagent, each field of a tool input with its real line breaks, the tool result, an urgent message, a plan and an error. No text is cut. A very long block has a **Collapse** button, and it starts open. When the app has only a part of a text, the view says so, with the size of the missing part when the app knows it.

The text of the agent and of a subagent shows as Markdown, as in the chat. Tool inputs, tool results, the thinking summary and errors show as plain text, with hidden characters visible.

A tool result is stored up to 256 KiB. The view loads a long one by itself. When a result is longer, the view gives the size of the missing part. A turn of an earlier version keeps its shorter result.

A tool call can have no result. On Codex, a command that the sandbox blocked has no tool call at all.

## The thinking summary {#thinking}

The app asks each CLI for its summary of the thinking of the model. The view "Agents" shows it live and stored, in full and open, apart from the text of the agent, with the label **Thinking (summary)**.

- A model of the provider writes this summary. Neither provider gives the full thinking of the model.
- The summary is for you only. The moderator, the other agents, a handoff note and a message never get it.
- When Claude Code refuses the option, the app starts it again with no option, and the agent runs with no thinking text. For Codex, a refusal was not tested. A turn with no summary shows nothing special.
- An [export](./templates-export-delete#export) also holds the thinking summary.

## What the view cannot show

The view shows only what the app stores. It cannot show:

- the full thinking of the model (only its summary),
- the output of a command while the command runs,
- the part of a tool result past 256 KiB,
- the compaction summary of a CLI, which the app never stores,
- the turns of an existing session before you brought it into the room.
