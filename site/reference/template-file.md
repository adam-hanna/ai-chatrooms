# The template file format

A template file holds the setup of one room: the room fields, the guardrails, the moderator and each agent with its form. **Import template…** reads a file into the New room wizard, and **Export template…** writes a saved template to a file. [Templates](../guide/templates-export-delete#template-files) tells how to use them.

## The encodings {#encodings}

One format, three encodings. The extension of the file name selects the encoding:

| Extension | Encoding |
| --- | --- |
| `.json` | JSON |
| `.toml` | TOML |
| `.yaml`, `.yml` | YAML |

Each other extension is an error. The three encodings hold the same fields with the same names and values.

## A short example {#short}

Each field is optional. A field that is not in the file gets the value that a new room or a new agent gets in the wizard, also the values of [Defaults for new agents](./settings#agent-defaults) and the guardrails of a new room. This file is valid:

<<< @/public/templates/short.toml

## The full example {#full}

This file gives each field. The three files hold the same template.

::: warning
The full example turns on `fullAuto` to show the field. Full auto runs each agent with no safety check of its CLI ([What "Full auto" means](../guide/permissions#full-auto)). The wizard asks you again before the room starts.
:::

::: code-group

<<< @/public/templates/full.toml

<<< @/public/templates/full.yaml

<<< @/public/templates/full.json

:::

## The fields {#fields}

`agents[]` is a list: each field with `agents[]` is a field of one agent. In TOML each agent is an `[[agents]]` table.

### The file {#file-fields}

| Field | Value |
| --- | --- |
| `version` | The format version: `1`. Not in the file: `1`. Another value is an error. |
| `templateName` | The name of the template, as text. The export writes it. The import shows it in the note of the wizard. The import does not save a template. |

### The room {#room-fields}

| Field | Value |
| --- | --- |
| `name` | The room name. |
| `brief` | The brief of the room: what the agents must do. |
| `repoPath` | The repository folder. Not in the file: the wizard asks for it. A relative path is relative to the folder of the file, so `"."` is the folder of the file. A path that starts with `~`, a network path (`\\server\share`, `//server/share`) and a device path are errors ([The repository path](#repo-path)). |
| `baseBranch` | The branch that each new worktree starts from. Not in the file: the current branch. |
| `fullAuto` | `true`: the room switch [Full auto for every agent](../guide/permissions#room-full-auto) is on. |

### The guardrails {#settings-fields}

The guardrails of the room, in the table `settings`. [Guardrails](../guide/rooms-agents-messages#guardrails) tells what each one does. A guardrail that is not in the file gets the value of a new room.

| Field | Value | Range |
| --- | --- | --- |
| `settings.depthCap` | The depth cap. | 1 to 100, or no limit |
| `settings.turnsPerAgentPerHour` | The turns of each agent in one hour. | 1 to 600, or no limit |
| `settings.concurrentTurns` | The turns that run at the same time. | 1 to 16, or no limit |
| `settings.turnBudget` | The turn budget of the room. | 1 to 100000, or no limit |
| `settings.duplicateWindowSecs` | The duplicate window, in seconds. `0`: no duplicate check. | 0 to 3600 |
| `settings.routingTimeoutSecs` | The time until a waiting message asks for you, in seconds. | 30 to 86400 |
| `settings.moderatorTurnsPerHour` | The moderator turns in one hour. | 1 to 600, or no limit |
| `settings.waitingPerAgent` | The waiting messages of each agent. | 1 to 50, or no limit |

### Each agent {#agent-fields}

| Field | Value |
| --- | --- |
| `agents[].name` | The agent name: 1 to 24 characters, lowercase letters a to z, digits 0 to 9 and `-`. |
| `agents[].role` | The role, as text (at most 200 characters). A role preset (such as `reviewer`, in any case) fills the description, the prompt and the default of the role in the settings for each of these fields that the file does not give, as the agent form does. As in the form, the wizard checks the model and the effort of the role default against the model list of the provider: a model that the list does not have goes back to the default of the CLI, and the note at the top of the form names the agent. |
| `agents[].about` | The description that the other agents see (at most 300 characters). |
| `agents[].provider` | The CLI: `claude` (Claude Code) or `codex` (Codex). |
| `agents[].model` | The model ID. Not in the file: the default of the wizard. |
| `agents[].effort` | `low`, `medium`, `high` or `max`. |
| `agents[].prompt` | The prompt of the agent. |
| `agents[].worktree` | `true`: the agent works in its own git worktree. |
| `agents[].permissionPreset` | `ask`, `edit_worktree` or `full_auto` ([The presets](../guide/permissions#the-presets)). |
| `agents[].contextPolicy` | `compact`, `restart` or `manual`: what the app does when the context is full. |
| `agents[].compactThreshold` | The context use that starts the policy, in percent: 50 to 95. |

### The moderator {#moderator-fields}

The table `moderator`. Not in the file: the wizard fills the moderator step as for a new room. With a provider and no model and no effort, the moderator gets the moderator model of that provider, as when you change the provider in the dialog. The moderator always runs on the preset Ask, with each request denied, and with no worktree, so the file has no field for them.

| Field | Value |
| --- | --- |
| `moderator.name` | The moderator name, with the rules of an agent name. |
| `moderator.settings.provider` | The CLI of the moderator, as `agents[].provider`. |
| `moderator.settings.model` | The model ID. |
| `moderator.settings.effort` | `low`, `medium`, `high` or `max`. |
| `moderator.settings.about` | The description that the agents see. |
| `moderator.settings.prompt` | The prompt of the moderator. |
| `moderator.settings.contextPolicy` | `compact`, `restart` or `manual`. |
| `moderator.settings.compactThreshold` | 50 to 95. |

## No value: `null` and `"none"` {#none}

JSON and YAML write "no value" as `null`. TOML has no `null`, so a file writes `"none"`: for example `turnBudget = "none"` in the table `settings` is "No limit". The text `"none"` means no value only in a field that takes no text (a number, an effort, a policy). In a text field, such as a role or a model, it stays the text.

In a field of an agent or of the moderator, no value is the same as a field that is not in the file: the wizard fills its value. In `settings`, no value is "No limit". In a text field, `null` (also YAML `brief:` with no value) is the same as a field that is not in the file.

## What a file never holds {#never}

A template file never holds:

- the trust of a repository,
- an "Always allow" rule,
- the setting "Use my API key",
- an adopted session, a session ID or a token.

These are records of one user on one computer. A file with such a field is an error, and an import never changes one of them.

A file also has no `isModerator` field: name the moderator in the table `moderator`.

## The checks and the limits {#checks}

- A file has at most 1 MiB, and at most 12 agents.
- A file with CRLF line ends reads as the same file with LF line ends.
- A YAML file has no anchor (`&`), no alias (`*`) and no tag (`!`), at most 16 nested lists and tables, and at most 20000 values. It has one document.
- A field that the format does not have is an error. The error names the field.
- A value of the wrong type is an error. The error names the field and, in TOML and YAML, the line.
- The import also checks the names, the text limits, the count of agents and the size of the prompts, with the checks of a saved template. **Start** checks the room again.

An error shows the name of the field and no value of the file. A check of the names and limits can name an agent or the repository path of the file, shortened.

## The repository path {#repo-path}

A file can name a folder outside its own folder. The import refuses:

- a network path: a path that starts with two slashes or backslashes, such as `\\server\share`, `//server/share` or `\\?\UNC\server\share`, and a path that starts with `\??\`,
- a path relative to a drive, such as `C:repo`, and a path with a drive after its first part, such as `repos/X:y` (on Windows such a part makes the rest relative to that drive; on macOS and Linux a `:` in a folder name stays valid),
- a path with the name of a Windows device in it, such as `NUL`, `CON`, `AUX`, `COM1` or `LPT1`, in any case and with or without an extension (`aux.git`, `con.d`). The import also checks the folder of the file with a relative path: `"."` from a file in a folder `aux` is refused. This error has its own text. Rename the folder, or leave out `repoPath` and choose the folder in the wizard.

The rule is the same on each system, so that a template file works on each system. The import reads these rules from the text of the path only. An absolute path loses its `.` and `..` parts too, so `/work/a/../repo` becomes `/work/repo`.

The app does not open the path of a file before you act: after an import, it checks the folder only when you click **Check**, **Start** or **Save as template**, or leave the path field. When the path is outside the folder of the file, the note at the top of the form names it.

## The repository path in an export {#export-path}

When you export a template into the repository folder of the template, or into a folder in it, the file gets a relative path (`"."`, `".."`). Then the file works in each clone of the repository. Else the file has no `repoPath`, so that it names no folder of your computer: the wizard asks for the path when you import the file. The file also has no `repoPath` when the repository path has a part with the name of a Windows device (such as `aux`), because the import refuses such a path.
