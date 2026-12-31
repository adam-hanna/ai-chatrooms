# Template files: start a room from a file (#665)

This design adds the import and the export of a room template as a file, in JSON, TOML or YAML. It is a part of `v0.2.0`. It adds to `docs/design-m2.md` (sections 10 and 11.5: templates), `docs/design-m4.md` (sections 2 and 6.5: the file panels of the core) and `docs/design-m5.md` (section 13.3: the moderator of a template), and changes them only where this document says so. PRD 4 (F1), 10 and 11.4 give the result.

## 1. The owner decisions (31 December 2026, issue #665)

1. The user can start a room from a file. Each prompt, each guardrail and each setting of a room and of its members can be in the file.
2. The file format stays complete when the app gets a new provider, a new setting of a room or a new field of an agent. A test fails when a new feature is not in the file format. The test finds the fields by itself, from the type, not from a list that a person must remember.
3. Never in a file: the trust of a repository, an "Always allow" rule, the switch "Use my API key" and an adopted session. These are records of one user on one computer.

The orchestrator added these points for the build (31 December 2026): the entry points in the UI, the core opens both panels, one schema with three encodings by the file extension, no second type for the fields, an absent field gets the value of the wizard, an unknown field is an error, the repository path rule, the limits, the selection rules of the YAML crate, and the six groups of tests (section 12).

## 2. The decisions of this design

| # | Decision | Section |
| --- | --- | --- |
| T1 | The schema is `version`, `templateName` and the keys of the JSON of `NewRoom`, with the same names and values. No second Rust type and no second TypeScript type has the fields. | 3 |
| T2 | `agents[].isModerator` is refused in a file. The moderator is the key `moderator`. | 3.2 |
| T3 | The text `"none"` in a field that takes no text means "no value" (`null`). TOML has no `null`, so this is the only way to write "No limit" of a guardrail in TOML. | 3.3 |
| T4 | The extension selects the encoding: `.json`, `.toml`, `.yaml` or `.yml`, in any case. Each other extension is an error. | 4 |
| T5 | The core reads and checks the file, and returns only the fields that the file gives. **The wizard fills each absent field**, with the same functions that make a new room, a new agent and the start moderator. | 5 |
| T6 | YAML: the crate `saphyr-parser` 0.5 (the event parser only). The core builds the value itself, refuses each anchor, alias and tag, and writes YAML with its own small writer. | 6 |
| T7 | Absent repository path: the wizard asks. A relative path is relative to the folder of the file. The export writes a path relative to the folder of the file when the file is in the repository. | 7 |
| T8 | A file has at most 1 MiB. A YAML file has no anchor and no alias, at most 16 open block collections and at most 20 000 events. | 8 |
| T9 | An error names the line and the field where the parser gives them, and holds no text of the file, but the name of an unknown key. | 9 |
| T10 | The import changes nothing in the database. Only Start makes a room, through `create_room` and its checks. | 10 |
| T11 | Two commands, both only on the computer: `import_template_file` and `export_template_file { id }`. The core opens the open panel and the save panel. No command takes a path. | 11 |

## 3. The schema

### 3.1 The keys

A template file is one table (an object in JSON, a mapping in YAML) with these keys:

- `version`: the integer `1`. Absent: `1`. Another value is an error. A later format that is not compatible raises it.
- `templateName`: the name of the template, as text. Optional. The export writes it. The import shows it in the note of the wizard; it does not save a template.
- Each key of the JSON of `NewRoom` (`src-tauri/src/model/view.rs`), with its JSON name and its JSON value: `name`, `brief`, `repoPath`, `baseBranch`, `settings` (the keys of `RoomSettings`), `agents` (a list of `NewAgent`), `moderator` (`NewModerator`: `name` and `settings`, the keys of `ModeratorSettings`) and `fullAuto`.

Each key is optional. The file layer (`src-tauri/src/template_file/schema.rs`) knows no field by name. It takes the keys of each table from the JSON of a skeleton `NewRoom` (one agent and a moderator, each field with an empty value). The skeleton is a struct literal with no `..`, so a new field of `NewRoom`, `NewAgent`, `NewModerator`, `ModeratorSettings` or `RoomSettings` does not compile until the skeleton has it, and it is then a key of the file with no other change. The export writes the JSON of the stored `NewRoom`. So a new field is in the format on both ways.

### 3.2 What the file layer refuses

- A key that the skeleton does not have: "unknown field `agents[0].trust`".
- `agents[].isModerator`. It stays in `NewAgent` only for the templates of an earlier version (`NewRoom::upgraded`). A file names its moderator in `moderator`, so a file cannot have two moderators.
- A key of the file root that is not a table, and a value of the wrong type: the check deserializes the file over the skeleton into `NewRoom` with `serde_path_to_error`, so the error names the field.
- After the type check, the core runs `validate_template` (the check of `save_template`, `hub/validate.rs`) on the file with neutral values in the absent required fields: a unique name, a provider ID, an absolute path. So a bad agent name, two agents with the same name, a text over its limit, the prompts of the room over the limit and more than 11 agents are errors of the import, with the text of the hub. `create_room` checks the room again at Start. It stays the gate.

### 3.3 No value: `null` and `"none"`

JSON and YAML write "no value" as `null`. TOML has no `null`. So in each encoding, the text `"none"` in a field that does not take text means `null`: for example `depthCap = "none"` is "No limit". In a field that takes text (a name, a prompt, a model, a branch), `"none"` stays the text. The check finds such a field by the type: when the deserialization of a field with the text `"none"` fails, the check puts `null` there and tries again.

In a field of an agent or of the moderator, `null` is the same as an absent key: the wizard fills the default (section 5). In `settings`, `null` is "No limit" (issue #447), and an absent key gets the default of a new room.

The TOML export writes `"none"` for each `null` that the import reads back as `null`, and leaves out each other `null` (a model, the base branch: absent and `null` give the same value).

## 4. The three encodings

| Extension | Reader | Writer |
| --- | --- | --- |
| `.json` | `serde_json`, with a value type that keeps the order and refuses a key that occurs two times | `serde_json`, pretty, in the order of the fields of `NewRoom` |
| `.toml` | `toml` 1.2 (`DeTable::parse` gives the line of each key) | `toml`, pretty: a prompt of many lines is a multi-line string, and the plain values of each table come before its tables |
| `.yaml`, `.yml` | `saphyr-parser` events, section 6 | the writer of section 6.2 |

The three encodings read to the same value (test 4). An empty file, a file with a value that is not a table at the root, and a YAML file with more than one document are errors.

## 5. The fill of absent fields: in the wizard

The core returns `TemplateFile { fileName, templateName, room }`. `room` holds only the keys that the file gives, after the checks, with `"none"` changed to `null` and a relative path made absolute. The wizard (`src/features/wizard/fileDraft.ts`) then fills the form:

- The room: the name, the brief and the path of an empty form (`emptyDraft`), the base branch as a wanted value with no repository (as a template), `fullAuto` off.
- The guardrails: each given key; each absent key gets the room defaults of the settings (M4), else the built-in values. A file with `settings` marks the guardrails as chosen, as a template does.
- Each agent: `emptyAgent` with the provider that Add agent gives (`defaultProvider`), the preset, the threshold and the worktree of "Defaults for new agents", the policy `null`. The given fields replace these. Each given field among the preset, the policy, the threshold and the worktree is chosen; each other one follows a later change of the defaults, as for a new agent.
- The moderator: absent, `startModerator` (the start values of `docs/design-m5.md`, section 14, which also read the model list). Given, the start moderator with the given fields over it. When the file gives the provider, the model or the effort, the moderator is fixed, as the moderator of a template.

The reason for the wizard: the start values of the moderator need the model list of each provider and the default prompt of the moderator, and only the wizard has them. A fill in the core would copy this logic, and the copies could differ. With the fill in the wizard, the values of an absent field are the values of a new room by construction. The test `fileDraft.test.ts` proves it: a short file (a name, a brief, one agent with a role) gives the form of a new room with Add agent, but for the given fields.

A role preset default (`AgentDefaults.roles`) applies only when the user selects a role preset in the agent form. The role of a file is text, as a role that the user types, so it gets no role preset default.

## 6. YAML

### 6.1 The crate

The selection rules: maintained, MIT or Apache-2.0 (no new MPL-2.0 crate), pure Rust, a limit or a refusal of aliases. The state on crates.io on 31 December 2026:

| Crate | State | Result |
| --- | --- | --- |
| `serde_yaml` | archived by its author in 2024 | no |
| `serde_yml` | a fork of `serde_yaml` with a history of unsound code | no |
| `serde_norway`, `serde_yaml_ng` | forks of `serde_yaml` on the C port `unsafe-libyaml`; last release 2024 | no |
| `yaml-rust2` 0.13.2 | MIT OR Apache-2.0, pure Rust; its loader copies the node of each alias, and its default feature adds `encoding_rs` | no |
| `serde-saphyr` 3.2.0 | MIT OR Apache-2.0, pure Rust, a budget for aliases; its `deserialize` feature adds `encoding_rs_io` and `encoding_rs` with the licence `(Apache-2.0 OR MIT) AND BSD-3-Clause`, which is not on the allow list of the notices | no, without a review of the licence |
| `saphyr-parser` 0.5.0 | MIT OR Apache-2.0, pure Rust, updated on 26 December 2026 by the `saphyr` project (the successor of `yaml-rust2`); two dependencies: `arraydeque` (MIT OR Apache-2.0, new) and `thiserror` (in the tree) | **selected** |

`saphyr-parser` gives events with their positions. `template_file/yaml.rs` reads the events in a loop with its own stack (no recursion) and builds the value:

- An anchor (`&a`), an alias (`*a`) and a tag (`!!str`, `!x`) are errors with their line. So a small file cannot expand to a large value, and no tag can select a type.
- A key is a plain or quoted text. A key that occurs two times is an error.
- A plain scalar follows the core schema of YAML 1.2: `null`, `~` and an empty value are `null`; `true` and `false` (also with a capital or in capitals) are booleans; a decimal, octal (`0o`) or hex (`0x`) integer is an integer; a decimal float is a float; `.inf` and `.nan` are errors. Each other plain scalar is text, so `no` and `on` are text (not YAML 1.1 booleans). A quoted scalar and a block scalar are text.
- `max_block_depth` 16 for the parser, and at most 20 000 events.

### 6.2 The writer

`template_file/yaml.rs` also writes YAML from the ordered value. A text with a line feed and no character that a block cannot hold is a literal block (`|`, `|-` or `|+` by its last line feeds, with an indentation number when it starts with a space). Each other text is double-quoted with the escapes of JSON, which YAML reads in the same way. A key that is not a plain word is quoted. A round trip of difficult texts is a test.

## 7. The repository path

- Absent, or an empty text: the form has no path, and the wizard asks for one, as for a new room.
- Absolute: the path as it is.
- Relative: the folder of the file joined with the path, with `.` and `..` removed by their text (no symbolic link is resolved). So `repoPath = "."` in a file at the top of a repository names that repository.
- A path that starts with `~` is an error: the app does not expand it.
- The check of the folder stays where it is: the wizard checks the path, and `create_room` refuses a path with no folder.
- The export: when the folder of the new file is the repository path or a folder in it, the file gets a relative path (`.`, `..`, `../..`). Else it gets the absolute path. The guide says that an absolute path names a folder of your computer.

## 8. The limits

- The file: at most 1 MiB (`MAX_FILE_BYTES`). The prompts of one room have at most 64 KiB (`MAX_ROSTER_PROMPT_BYTES`), so no valid template comes near it. A larger file is refused before it is read in full (`platform::read_regular_file`, which also refuses a symbolic link, a FIFO and a device).
- YAML: section 6.1. JSON: the recursion limit of `serde_json` (128). TOML: the limits of the parser of `toml`.
- The prompt, description, name and agent limits of the hub (section 3.2).

## 9. The errors

An error of a file is a `CommandError` of the kind `invalid` with a text such as:

``line 12, field "agents[1].effort": expected one of `low`, `medium`, `high`, `max` ``

The wizard shows it as "The file was not imported: " and the text.

- A parse error gives the line and the column, and the words "not valid TOML" (or JSON, YAML). The text of the parser can quote the file, so only the debug log has it.
- A type error gives the field. TOML and YAML also give the line of its key; JSON gives no line for a type error. The text has only the expected type (the part after "expected" of the serde text), never the value of the file.
- An unknown field gives its path, with the name of the key cut to 64 characters and escaped.
- A check of the hub gives the text of the hub, as at Start. Such a text can name an agent of the file.
- Each error of a file goes to the log only at the debug level (`support::log_failure` logs `invalid` at debug). The file name is the name that the user chose in the panel.

## 10. Never in a file

`NewRoom` has no field for the trust of a repository, an "Always allow" rule, the switch "Use my API key", a provider route, an adopted session, a session ID or a token. A file with such a key fails as an unknown field. The import writes nothing: it reads the file and returns the fields to the wizard. Start sends a `NewRoom` to `create_room`, as for a template. The confirmation of Full auto at Start stays as it is. A test checks that no key of the skeleton names one of these records.

## 11. The commands and the panels

- `import_template_file` → `TemplateFile | null`. The core opens the open panel with the filter "Template files" (`json`, `toml`, `yaml`, `yml`), reads the file and checks it. `null`: the user cancelled.
- `export_template_file { id }` → `ExportReceipt | null`. The core reads the template (`get_template`, with the M5 form), opens the save panel with the name `<template slug>.toml` and the filters TOML, YAML and JSON, and writes the file in the encoding of the extension of the chosen path. The write is the write of the room export: a new file with mode 0600 and a random name in the same folder, then a rename. A failed write leaves no file.
- Both commands are only for the computer (`src-tauri/remote/src/surface.rs`, `NEVER_ON_A_PHONE`): they open a panel on the computer. The phone form shows neither button (`platform.canRun`).
- The panels are behind two traits of `template_file/` (`OpenPanel`, `SavePanel`), as the room export. The command uses the Rust side of the dialog plugin; it reads the plugin with `try_state`, so a runtime with no plugin (the IPC tests) gets an error and not a panic. The tests give stand-ins. No test opens a real panel.

The UI: "Import template…" under "Start from a template" (the wizard and the Templates button of the sidebar show this list), and "Export template…" in the row of each template. After an import, a note at the top of the form names the file: "The form has the values of the file "team.toml" (template "Billing team"). Check each value before you start." When the file turns on Full auto (the room switch or the preset of an agent), the note says so.

## 12. The tests

The integration tests are in `src-tauri/tests/template_file.rs`, the unit tests in `template_file/`, the UI tests in `src/features/wizard/fileDraft.test.ts` and the template tests. The full examples are in `site/public/templates/` (`full.json`, `full.toml`, `full.yaml`, `short.toml`), and the reference page `site/reference/template-file.md` shows them.

1. **Each field has an example.** The test reads `full.json` and walks each leaf of the JSON of the skeleton (`agents[]` and the moderator included). Each leaf must have, in the example, a value that differs from the value of the skeleton (an empty text, `false`, `null`, the built-in default). For a leaf of `agents[]`, one agent with another value is enough. A new field with no example value fails, with its path in the text.
2. **The round trip through the real create path.** The full example becomes a room through `create_room_with` (the body of `create_room`), on a core with a `FakeProvider` for each provider of the catalog, in a temporary git repository. `room_template_with` of that room must equal the file. A field that the create or the template read drops fails the test.
3. **Each value of each list.** For each provider of the built-in catalog, each `PermissionPreset::ALL`, each `Effort::ALL` and each `ContextPolicy::ALL`, in each encoding: write a template and read it back to the same value. The lists come from the catalog and the types (`ALL` of `text_enum!`), not from the test.
4. **The three encodings agree.** `full.json`, `full.toml` and `full.yaml` read to the same value. Also, `full.toml` and `full.yaml` are exactly the export of `full.json`, so the reference page shows what Export template… writes.
5. **The reference page.** `site/reference/template-file.md` names each leaf of the skeleton (for example `` `agents[].permissionPreset` ``).
6. **The errors.** An unknown field, a wrong type, a bad agent name, a text over a limit, two moderators (`isModerator`), a file over 1 MiB, a YAML alias (also the "billion laughs" form), an unknown extension and an unknown `version`. Each error names its field or line where the format gives it, and holds no value of the file.

Also: the fill of the wizard (section 5), the export (mode 0600, no partial file, the relative path), the panels with stand-ins, the phone form with no buttons, and the commands of the phone surface.

## 13. Changes of other documents

- `AGENTS.md`: the module `template_file/` in the layout and in the rule about provider names; the rule "each new setting of a room or of a member goes into `NewRoom`, and the full example files get a value for it".
- `tests/architecture.rs`: `template_file` is in `PROVIDER_FREE` and in `NO_REMOTE_ACCESS`.
- PRD 4 (F1), 10 (the note about the template type) and 11.4: a room can start from a template file.
- `site/guide/templates-export-delete.md` and the new page `site/reference/template-file.md`.

## 14. Points for the owner

- T2 refuses `isModerator` in a file. A template of an earlier version keeps it in the database; its export writes the M5 form.
- T7 writes an absolute path in an export to a folder outside the repository. The file then names a folder of your computer (with your user name). The alternative is to leave the path out of each export.
- Section 5: the role of a file gets no role preset default.
