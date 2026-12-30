# Permissions and approvals

Each agent has a permission preset. The preset decides what the agent can do without asking you. When an agent asks, the request goes to the approvals tray.

## The presets

| Preset | Meaning |
| --- | --- |
| **Ask** | Every file edit and command asks you. On Codex a command asks less (below). |
| **Edit in worktree** | The agent edits files in its working directory with no request, and an edit outside it asks. Claude Code asks more often than Codex: it asks before most commands. On Codex a command runs in a sandbox with no request: the sandbox stops a write outside the working directory, but a command can read each file that your user account can read ([below](#reads)). This is the default preset. |
| **Full auto** | Nothing asks. The agent runs with the safety checks of its CLI off. |

The two CLIs keep these limits in different ways. Under the preset select, the agent form shows the line of the selected preset for the chosen provider:

| Preset | Claude Code | Codex |
| --- | --- | --- |
| Ask | Claude Code asks before each edit and each command. | Codex asks before each edit. A command that only reads runs with no request. A command that writes is blocked by the sandbox, with no request, unless the agent asks to run it with no sandbox. |
| Edit in worktree | Edits in the working folder run with no request. Each git commit asks. Claude Code asks before other commands. | Edits in the working folder run with no request. Codex runs commands in its sandbox, which can write only in the working folder. A git commit fails in the sandbox with no request, and asks only when the agent asks to run it with no sandbox. |
| Full auto | Nothing asks before an edit or a command. The safety checks of the CLI are off, and no sandbox limits the agent. Nothing stops a write outside the repository path. | The same as Claude Code. |

More facts:

- The default preset for a new agent is **Edit in worktree**. Change the default in Settings, "Defaults for new agents", and the preset of one agent in its form.
- The moderator has no preset choice. It runs on Ask, and the app denies each of its requests. See [Moderated rooms](./moderated-rooms#what-the-moderator-can-and-cannot-do).
- A change of the preset applies at the next turn of the agent.

### Allowed commands on Codex {#codex-no-sandbox}

On Codex, each command that you allow runs with no sandbox: **Allow once**, each **Always allow** button, and each later request that a rule allows. Such a command can write outside the working directory. The approvals tray says so on each Codex command request. A rule for the start of a command allows many commands, so on Codex each of them runs with no sandbox: the tray shows a warning before you click such a rule, and the Edit dialog shows it on the rule ([Always allow](#always-allow)).

### What an agent can read {#reads}

The app sets no read limit for an agent, on each preset. Only the moderator has a read limit.

- **Codex.** On Ask and on Edit in worktree, the sandbox stops writes, not reads. A command that only reads runs with no request, also for a file outside the working directory, for example in your home folder.
- **Claude Code.** On Ask, a command that only reads, such as `ls`, ran with no request in a test. A read outside the working directory on Edit in worktree was not tested. Do not count on a request before such a read.
- What an agent reads goes to the provider of its CLI as a part of the turn. See [What can leave your computer](../reference/data-and-privacy#what-can-leave).

### Allow rules in your Claude settings

Allow rules in your Claude settings also apply. A repository that you trust loads its hooks, `CLAUDE.md`, skills and output styles, and the allow rules of an untracked `.claude/settings.local.json`; the allow rules of its `.claude/settings.json` do not apply unless you also trusted the folder in Claude Code itself.

An allow rule that applies lets an agent on Ask or Edit in worktree act with no request. The app never writes to the settings files of a CLI.

## What "Full auto" means {#full-auto}

Full auto runs the agent in the bypass mode of its CLI:

- Nothing asks before an edit or a command.
- The safety checks of the CLI are off, and no sandbox limits the agent.
- Nothing stops a write outside the worktree or the repository path.

Full auto does not change two things:

- The agent still reaches only the bus of the room, and no other MCP server.
- The agent still works in its worktree or in the repository path. Only the limit is gone.

An agent on Full auto shows a warning badge on its card. The wizard shows a warning before you start a room with such an agent. When you set Full auto as the default in Settings, the page shows the same warning.

Use Full auto only in a repository and on a computer where you accept that an agent can run any command.

### Full auto for every agent {#room-full-auto}

The room switch **Full auto for every agent** puts each agent of the room on Full auto, also an agent that you add later. The moderator stays on Ask. The switch is in **Room settings**, and in the agent step of the New room wizard.

- **On.** A dialog "Turn on Full auto for every agent?" names the agents and gives the Full auto warning. Click **Turn on Full auto** to confirm. In the wizard, **Start** asks you to confirm it. Each agent runs on Full auto from its next turn.
- **Off.** No dialog. Each agent runs on its own preset again. The switch never changes the preset of an agent: the Edit form of an agent says "This room is on Full auto: the agent runs on Full auto, whatever this preset is." An agent that you added while the switch was on has the preset of its form, which starts at the default of Settings.
- **An agent that runs a turn now** changes when that turn ends. After off, its badge says "Full auto until this turn ends" until then. A request that waits in the approvals tray still waits for your answer. The change can restart the process of an agent. Its context stays.
- While the switch is on, the room shows **Full auto** next to its name in the list of rooms and in the room header. The timeline shows each change, with the names of the agents.
- A [template](./templates-export-delete#templates) holds the switch. The save of a template asks nothing: the confirmation comes at **Start** of the room.
- No agent and no bus tool can turn the switch on.

## The approvals tray

The **Approvals** button in the top bar shows the count of open requests of all rooms. Each request shows the room, the agent, the tool, the exact input and the working directory of the agent.

![The approvals tray with one request: an agent wants to run a git commit](/images/approvals-light.png){.shot-light}
![The approvals tray with one request: an agent wants to run a git commit](/images/approvals-dark.png){.shot-dark}

| Action | Key | What it does |
| --- | --- | --- |
| **Allow once** | A | Allows this request. |
| **Always allow …** | | One button for each rule that the app offers for this request, under "Always allow for" and the name of the agent. A click allows this request and keeps the rule ([below](#always-allow)). |
| **Deny…** | D, then Enter | **D** opens the reason field. You can write a reason for the agent. **Enter** denies the request. The turn continues. |

Arrow keys move between the requests.

- The agent shows "Needs approval" until you answer. The other agents keep working.
- A request that closes with no answer leaves the tray, for example when the turn stops.
- For a Codex file change, the input is the list of paths with the diff of each file.

### Always allow {#always-allow}

Under **Allow once** and **Deny…**, a request shows "Always allow for" and the name of the agent, with one button for each rule that the app offers. Each button shows the words of its rule before you click it. A click allows this request and keeps the rule. When a later request of the same agent matches a rule, the app answers Allow, and the tray does not show the request.

The app keeps each rule itself. Neither CLI keeps such a rule longer than its process, and the app never writes a rule to the settings files of a CLI.

#### The choices for a command {#always-allow-choices}

For a shell command, the tray can offer two kinds of rule:

- **Always allow each `git commit` command.** This is a rule for the start of a command. It lets the agent run each command that starts with these words, with any words after them and in any folder. For example, a click on this button for `git commit -m "fix the test"` allows each later `git commit` of this agent, with any message and any option. The words are the first two words of the command when the second word is a plain word, such as a subcommand. Else they are the first word only. When the first word alone is a different rule, the tray also offers it, for example **Always allow each `git` command**: that rule allows each `git` command. When the tray offers several buttons, the first one is the proposal of the app: it has a strong border.
- **Always allow this exact input.** This is the exact rule. It lets the agent use the same tool again with no request when the input is the same as this one. The rule does not compare the description that the agent writes, the time limit of a Bash command, or the reason that the agent gives for a command. Each other change asks again.

A line can hold several commands. Such a line runs with no request only when each of its commands has a rule, or when an exact rule has the same input. For such a line, the button names the start of each command, and one click keeps one rule with all of them. That rule also allows each of its commands alone, and in other lines.

A file edit, a file change and each other tool that is not a shell command get only the exact rule.

#### When the tray offers only the exact rule {#exact-rule-only}

For some commands the tray offers only **Always allow this exact input**, and says "The app offers no rule for the start of this command". This occurs when:

- The app cannot read the command line with certainty. The app reads only a small part of the shell language: the part that each common shell reads in the same way. Each other line gets only the exact rule. A later line of this kind asks, also when a rule exists for its command, unless an exact rule has the same input.
- The request asks for more than the command.
- The CLI sent the command in a form that the app does not know.
- The command runs on Windows in PowerShell or `cmd`. This is the case for each Codex command on Windows.

#### What a rule allows {#always-allow-limits}

Choose each rule with care. These are the limits:

- **A rule for a command allows everything that this command can do**, also when the command runs other programs or reads its arguments as code. For example, a rule for `npm run` allows each script that `npm run` starts, also a script that the agent changes later. The app does not judge what a command does, and has no list of safe or dangerous commands.
- **A rule does not check the files that a command runs.** If the agent changes them later, the same command runs the changed files with no request.
- **The folder.** A rule for the start of a command matches in each folder. On Claude Code, the exact rule does not compare the folder either: it also allows the same command in another folder, also when the tray shows a working directory for the request. On Codex, the exact rule compares the working directory of the request. The hint under the buttons of a command request says which of these is true for that request.
- **Your shell.** An alias, a function or the `PATH` of your shell can change what a word runs. A rule for `git` allows the `git` of your shell.
- **One command can change a later command of the same line.** A command can change what a later command of the same line runs, for example when it sets a variable or an alias. A rule for that command allows this, also when the later command has a rule of its own.
- **On Codex, a command that a rule allows runs with no sandbox.** See [Allowed commands on Codex](#codex-no-sandbox).
- A rule does not change the preset of the agent. It only answers a request that the preset makes. No rule applies to the moderator.

#### See and remove the rules {#see-rules}

The **Edit** dialog of an agent has the section **Always allow rules**. It lists each rule of the agent with its tool, its kind ("Exact input only", "Each command that starts with:" and its words, or "Each command that starts with one of:" and the words of each command of a line), the input of the request that made it, and the time when you added it. A rule for the start of a Codex command shows "These commands run with no sandbox."

Click **Remove** next to a rule, then **Remove rule** to confirm. The agent then asks again before this action. A rule for a line with several commands is one rule: **Remove** removes all of its words.

## Settings of a repository {#repository-trust}

A repository can hold settings files for the CLIs, for example `.claude/settings.json` or `.codex/config.toml`, and instruction files such as `CLAUDE.md` or `AGENTS.md`. Settings files can run programs on your computer and let an agent act with no approval request, also on the presets Ask and Edit in worktree. You decide in the app, for each repository, if the agents load them. The default is not trusted.

- **Not trusted.** The CLIs load your own settings, and no settings file or instruction file of the repository. They do not list the skills of the repository; Codex then also does not list your own skills, and a `$<name>` mention of a skill in a message still loads it. The app tells each agent to read the instruction files with its file tools. The permission preset applies as before. Your own hooks and plugins still run, also a hook that names a script of the repository.
- **Trusted.** The CLIs load the settings files and the instruction files of the repository. Claude Code loads its hooks, `CLAUDE.md`, skills and output styles; the allow rules of its `.claude/settings.json` do not apply unless you also trusted the folder in Claude Code itself. Codex loads `.codex/config.toml`, its hooks and its rules, and `AGENTS.md`: a rule of the repository lets a matching command run with no approval request and outside the sandbox, also on Ask and Edit in worktree. Each agent loads the files of its own working folder at each start, so a worktree on another branch can load other files. Only the bus MCP server starts, as on each preset.
- The switch **Trust the settings of this repository** is in the New room wizard after **Check**, in **Room settings**, and in Add agent for a session in another folder. The wizard lists the settings files that it found, and saves the trust at once (it stays when you cancel the wizard). A change applies at the next start of each agent. A room on a repository that is not trusted shows "Repository settings not trusted" in its header.
- The app keeps the trust in its own database, never in the files of a CLI, and does not use the trust that you gave in a CLI. The key is the path of the repository root. If you move a repository, trust it again at the new path. If you replace a repository with another one at the same path, the new one has the old trust: turn it off first.
- Rooms of an earlier version start as not trusted. Each such room shows one notice in its timeline.
