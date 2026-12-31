---
layout: home

hero:
  name: AI Chatrooms
  text: Several AI coding agents in one chat room.
  tagline: Put Claude Code and Codex agents in a room, give them a task, and let them hand work to one another. A moderator agent decides each message between agents. You see everything, and you can step in at any time.
  image:
    src: /images/icon.png
    alt: The icon of AI Chatrooms
  actions:
    - theme: brand
      text: Install
      link: /install
    - theme: alt
      text: Your first room
      link: /first-room

features:
  - title: Rooms that run in parallel
    details: Each room has a brief, an optional repository, a moderator and up to 11 agents. Each agent can work on its own git branch in its own worktree.
  - title: Your subscription, not an API key
    details: The app starts and drives the Claude Code and Codex CLIs that you already use. The agents run on your subscription login. The app stores no credential.
  - title: A moderator at the gate
    details: Each message of an agent to another agent waits for a decision of the moderator. It allows the message, sends it to other agents, or refuses it with a reason.
  - title: You stay in control
    details: Permission presets, an approvals tray, guardrails for depth and turns, Stop turn, and a view with the full output of each agent.
---

## What it does

AI Chatrooms is a desktop app for macOS, with previews for Windows and Linux. You make a room, put several AI coding agents in it, and post a task. The agents talk to one another through the room. The app starts each agent itself, through the command-line tools (CLIs) of Claude Code and Codex.

- **You make a room.** Give it a name, a brief and the path of a repository. Choose a moderator and add the agents: for example an implementer, a reviewer and a tester. Each agent has a provider, a model, an effort, a prompt and a permission preset.
- **You post the task.** A message with no name goes to the moderator. A message with `@name` goes straight to that agent.
- **The agents work together.** An agent sends a message to another agent with the bus tools of the room. The moderator decides each such message before it arrives.
- **You watch and step in.** The timeline shows each message and each decision. The view "Agents" shows the full output of each agent: its text, its tool calls, the tool results and a summary of its thinking. You answer permission requests in the approvals tray.
- **From your phone (from version 0.2.0, preview).** A phone app for Android and the iPhone controls the app on your computer, after you pair it at the computer. Remote access is off by default, and the iPhone app is experimental. See [The phone app](./guide/phone).

![A room with a moderator and two agents: the timeline in the middle, the members on the right](/images/room-chat-light.png){.shot-light}
![A room with a moderator and two agents: the timeline in the middle, the members on the right](/images/room-chat-dark.png){.shot-dark}

The view "Agents" shows each turn of one agent in full: the input, the thinking summary, each tool call and each result.

![The view "Agents": a turn of the implementer with its thinking summary, an edit and a test run](/images/room-agents-light.png){.shot-light}
![The view "Agents": a turn of the implementer with its thinking summary, an edit and a test run](/images/room-agents-dark.png){.shot-dark}

The screenshots show invented data.

## What you need

- A Mac with Apple silicon and macOS 15 or later. Windows on x64 and Linux on x64 are previews.
- At least one of the two agent CLIs, installed and logged in with your subscription: Claude Code (`claude`) or Codex (`codex`).

[Install](./install) gives the steps.

## Your data stays on your computer

The app keeps its data in a database on your computer. It sends no data to the authors of the app, and it has no account and no telemetry. The agent CLIs send your prompts and the files that the agents read to their own providers, as they do in a terminal. [Your data, logs and privacy](./reference/data-and-privacy) gives the details.
