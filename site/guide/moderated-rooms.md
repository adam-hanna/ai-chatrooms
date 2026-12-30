# Moderated rooms

Each room has one moderator. The moderator is an agent that you choose: a provider, a model, an effort and a prompt. It gets no worktree and cannot edit files. It decides each message that an agent sends to another agent:

- **Allow.** The message goes to the agents that the sender named.
- **Redirect.** The message goes to other members.
- **Refuse.** The message goes to no member.

For a redirect and a refusal, the moderator must give a reason. The app then sends a decision notice with the reason to the sender. Nobody changes the text of a message.

## What is held, and what is not

- Your own messages are never held. A message from you goes to the agents that you name. With no name, it goes to the moderator. An urgent message is never held.
- A message of an agent to the moderator only, or to you only, is not held. An FYI is not held: it goes to nobody and starts no turn.
- A message of an agent to another agent is held, also a reply to a message that the moderator allowed. A message that is held shows "Waiting for the moderator." in the timeline. You read it at once.
- Only the sender, the moderator and you read a decision notice and its reason. The other agents cannot read a message that waits or that the moderator refused, also not with the bus tool `read_log`.
- Only you and the moderator can send a message to `@all`.
- In a room that is not closed, you can decide a waiting message yourself: **Deliver**, **Redirect…** or **Dismiss…**. For you, the reason is optional. The sender is told in each case.
- When the moderator does not decide a message in time (the room setting "Time until a waiting message asks for you", 300 seconds by default), or in two of its turns, the message shows "Waiting for a decision" and asks for you. The moderator can still decide it.

## When the moderator cannot run {#when-the-moderator-cannot-run}

- While the moderator cannot run, no message between agents arrives. The line of each waiting message in the timeline says why, for example "Waiting for the moderator: it is starting.".
- When the moderator has an error, is held or is stopped, the room view also shows a banner with the count of waiting messages. The banner does not show for a pause that you started: the room header shows the pause.
- You can deliver each waiting message yourself.

## What the moderator can and cannot do

- It starts in an empty folder of the app. It gets no worktree, and the app never trusts that folder, so no settings file of a repository loads for it.
- It runs on the preset Ask, and the app denies each permission request of the moderator at once, with no request in the approvals tray. No "Always allow" rule of the app applies to it. So it cannot edit a file.
- A Claude Code moderator starts in its empty folder. Claude Code asks for a read outside that folder and for most read-only commands on such a path, and the app denies each request. The allow rules of your Claude settings can allow a read with no request (below).
- For a Codex moderator, the app sets a Codex permission profile that can read only its empty folder and the system files that programs need, and can write nothing. It also turns off the shell, the image viewer and the web search of the moderator. When Codex reports a weaker sandbox for the moderator (for example because a managed Codex configuration does not allow the profile, or the Codex CLI is too old), the moderator does not start, and its card shows the reason. Permission profiles are a Beta feature of Codex, and a live test does not prove this limit yet.
- The allow rules in your own Claude settings (`~/.claude/settings.json`) also apply to a Claude Code moderator. Such a rule lets it act with no request.
- The moderator reads each message between agents, so a hostile message can make it decide wrongly. The app sets a read limit of the CLI for a moderator on both providers. On Codex this limit is a Beta feature of the CLI. A live test confirmed that Codex starts the moderator with the limit and reports it, but not that it refuses a read, because the moderator tried none. The moderator is thus not a security boundary. Do not keep secrets where an agent CLI can read them.
- The moderator can look at the turns of the other agents (`read_turns`), stop a running turn (`stop_turn`), and ask for a compaction (`compact`) or a restart with handoff (`restart`) of an agent. In one hour, it can use `stop_turn`, `compact` and `restart` at most 6 times for one agent and 30 times for one room. After that, the tool tells it to ask you.
- It can propose to close the room (`close_room`). The room closes only when you click **Accept**.

## The cost

- Each message of an agent to another agent costs one turn of the moderator before the recipient gets it. A message that the moderator allows thus costs two turns: the moderator, then the recipient. A redirect or a refusal also starts a turn of the sender, which gets the reason. One turn of the moderator gets at most 10 waiting messages.
- Your messages to an agent cost no turn of the moderator.
- Each turn of the moderator counts in the turn budget of the room. The room header shows "Moderator turns".
- Use a fast model with a low effort for the moderator. The wizard suggests the fast model of each provider with the effort `low`, when the model list of the CLI has that model and you did not set a default for the moderator in Settings.
- Two room settings limit the moderator: "Moderator turns in one hour" (120 by default) and "Waiting messages for each agent" (5 by default). At the first limit, the moderator waits, and the time limit sends the waiting messages to you. At the second limit, the agent cannot send one more message to another agent until one of its messages is decided.

## The New room wizard and the members panel

- The wizard starts with the moderator row ("2. Moderator") and no agents. The moderator row is always there. Click **Edit** in the row to change the name, the provider, the model, the effort, the description or the prompt. Add each agent with **Add agent**. When the core refuses the room, the reason shows next to **Start**.
- Each agent, also the moderator, has an optional description: the field **About this agent**, at most 300 characters. Write in it what the agent does, for the other agents. Each agent gets the name, the role and the description of each other agent and of the moderator. An agent gets the full prompts of the others only when it asks for them (the `members` tool). The moderator gets the full prompt of each agent. The prompts of one room have a limit of 64 KiB together.
- In a room, the moderator card is the first card of the members panel. **Edit** changes its model, its effort, its description and its prompt. **Replace** starts a new moderator, also on another provider: its session and its context end, and the messages that wait stay for the new moderator. The app never removes the moderator of a room.

## Rooms of an earlier version

- Each room with an agent shows one notice in its timeline: from this version, the moderator decides each message between agents. The messages before the notice were delivered with no gate decision.
- A room with no moderator holds each message of an agent to another agent for you. A banner says so, with the button **Add moderator**. Until you add one, deliver, redirect or dismiss each waiting message yourself.
- A room with a moderator of an earlier version: at the first start of the room on this version (for a closed room, at **Reopen**), the app replaces that moderator. The new moderator has the same provider, model, effort and prompt, a new session, and the limits of a moderator above. If the earlier moderator had a worktree, the worktree and its branch stay in the repository. The app does not use them and does not delete them. The member card shows their path. The messages that waited for the earlier moderator go to the new one.
- A message of yours that waited for a moderator of an earlier version becomes a normal message. It is not held.

## Known limits

The limits of a moderated room are on [Known limits and troubleshooting](../reference/limits-and-troubleshooting#moderated-rooms).
