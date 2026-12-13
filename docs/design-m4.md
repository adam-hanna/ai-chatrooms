# Engineering design for M4

This document fixes the contracts that the M4 code is built on (PRD 13, M4 "Breadth"; epic #30). It adds to `docs/design.md` (M1), `docs/design-m2.md` (M2) and `docs/design-m3.md` (M3). The three stay valid. Read the PRD sections that each part names, then the earlier designs, then this document.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (section 19 and `docs/design-m4-issues.md`).
- Where this document changes a rule of an earlier design, section 16 names the rule. Each other rule stays.
- Where this document and the PRD differ, section 17 lists the difference. Issue 0.3 (wave 0) corrects the PRD after the owner answers section 18.
- Section 18 lists the decisions of the owner. Each one has the options and a recommendation. The design follows the recommendation. A different answer changes the sections that the decision names.

The vendor facts come from `docs/drivers.md` (Claude Code 2.1.335 and 2.1.341, codex-cli 0.158.0 and 0.177.4) and from the earlier designs, read on 13 December 2026. Each fact that `docs/drivers.md` does not record has the mark **not tested**, and section 15.3 has a live check for each one that code depends on.

## 1. Scope

In M4 (PRD 13, epic #30):

| # | Item | PRD | Section |
| --- | --- | --- | --- |
| 1 | `providers.json`: the provider catalog (names, login commands, tested versions, fallback model list, the preset and help texts that the UI shows) | 6.3, 11.6, 14 | 5 |
| 2 | Urgent messages (steer) | F4, 6.1, 7.1, 7.4, 11.3; decision 1 of `docs/design-m3.md` | 7 |
| 3 | Export a room as Markdown or JSON. Delete a closed room (decision 7) | 11.8, 12 | 8 |
| 4 | The other groups of the settings page: Providers, the rest of "Defaults for new agents", "Defaults for new rooms", Notifications, Data | 11.8 | 9 |
| 5 | Provider detection and status: path, how it was found, version, untested-version warning, login state, route, CLI path setting. The API-key route (decision 1) | 5 (b) to (e), 11.8, 13 (M1 row), 14 | 6 |
| 6 | Desktop notifications | 7.5, 11.8 | 10 |
| 7 | The installer and the release build for macOS. The Finder launch of #33 (a release blocker). Linux still builds | 2 (D4, D5), 5 (a), (f), 14 | 11 |
| 8 | Rotating log files (#231) | 12 | 12 |
| 9 | Carried-over bugs: #307, #311. The items of #293 that this section places in M4. Size limits for the texts that go into turn inputs | 8.6, 7.4 | 13 |

Not in M4:

- **Deferred by the owner, after v1** (PRD 1, 5, 6.5): Windows and WSL, Gemini CLI and the ACP driver, external members and their bus tools (`read`, `ack`, `wait_for_messages`), the stdio proxy `aichatrooms bus-proxy`. Epic #30 still lists them: issue 0.3 updates the epic (section 17, item 15).
- **Not asked by the PRD:** an automatic updater, a login flow that the app starts (`account/login/start` of Codex is not tested), the Test button with a real turn (decision 3), the fallback with one Claude process for each turn and the bus tool `permission_prompt` (decision 2 of `docs/design-m3.md`).
- **The "later" list of #293** (section 13.3).

**A smaller M4.** The usage budget of the owner is tight. Section 18, decision 0, lists the items that can move after v1 with no effect on the other items: notifications (6), delete room (part of 3), the defaults for role presets and for new rooms (part of 4), the user overlay of `providers.json` (part of 1), and the PRD 12 review (5.3). The items that must stay for a v1 release: steer (the PRD names it), provider detection with the Finder run (release blocker #33), export, the settings groups Providers and Data, the installer and the log files.

## 2. Module map changes and ownership

```
src-tauri/
  providers.json              New. The built-in provider catalog (section 5). Compiled into the binary.
  templates/steer_input.txt   New. The text of a steered input (section 7.5).
  src/
    catalog/                  New. Reads and checks providers.json (section 5). Knows no provider by name.
      mod.rs                    The types and `load`.
      overlay.rs                The user file in the data directory.
    notify/                   New. Desktop notifications (section 10). Knows no provider.
      mod.rs                    `Notifier`: an `EventSink` that passes each event on and decides a notice.
      rules.rs                  The pure rules: event and state in, notice out.
      desktop.rs                The call of the notification plugin.
    logging.rs                The file layer (section 12).
    logging/rotate.rs         New. The size-rotating file writer.
    export/                   New. Room export (section 8). Knows no provider.
      mod.rs, markdown.rs, json.rs
    model/
      settings.rs             RoleDefault, ProviderSettings, NotificationSettings (section 3).
      view.rs                 ProviderStatus fields, ProviderTexts, CliSource, DataInfo, ExportFormat,
                              ExportReceipt, MessageDraft.urgent, CapabilityView.steer.
    store/
      settings.rs             The new app_meta keys (section 4).
      hub.rs                  claim_urgent_deliveries, delete_room (section 4.2).
      read.rs                 room_export (a read snapshot).
      supervisor.rs           drop_handoff_note (#311).
    cli_env/                  Route choice, keyed environment, CLI source, version check (section 6).
    drivers/
      mod.rs                  ProviderDescriptor split, DriverContext.route, InputsCancelled,
                              NotSteerable (section 7.2).
      claude/, codex/         steer (section 7.3), route check with the chosen route (section 6.4).
      fake.rs                 Steer steps.
    hub/
      routing.rs              Urgent rules of a post (section 7.4).
      members.rs              ClaimUrgent, DeleteRoom (section 7.4, 8.3).
      validate.rs             Size limits (section 13.2).
    supervisor/
      machine/steer.rs        New hook file: the steer rows (section 7.6).
      actor/steer.rs          New hook file: the steer effects.
      machine/context.rs, machine/session.rs   #307 rows, #311 effect (section 13).
      turn_input.rs           render_steer_input.
    commands/                 New areas: data.rs, notify.rs. Changed: providers.rs, settings.rs, rooms.rs.
  tests/
    m4_scenario.rs            New. The "done when" with FakeProvider (section 15.1).
    live_m4.rs                New. Steer and export with the real CLIs (section 15.2).
    live_m4_checks.rs         New. The live checks of wave 0 (section 15.3).
.github/workflows/release.yml New. The macOS release build (section 11).
src/
  features/settings/          The new groups, one file for each (section 14.3).
  features/composer/          The Urgent toggle.
  features/agentForm/         Texts from ProviderStatus.texts; role defaults.
  features/roomSettings/      Delete room, Export.
```

Module rules that change:

| Module | Change |
| --- | --- |
| `catalog` | Reads `providers.json` as data. Holds no flag that a driver passes, no route variable, and no rule that weakens a safety check. Knows no provider by name. |
| `cli_env` | Chooses the route of each provider (subscription, or API key with the opt-in). Gives each provider its environment. Still knows no provider. |
| `notify`, `export` | Know no provider. Read events and store rows only. |
| `supervisor` | Calls `steer`. Still no provider name: it reads `Capabilities.steer`. |
| `hub` | Writes the urgent claim and the delete of a room. |
| `commands` | No command takes a file path from the UI to write or to run. The core opens each file panel itself (section 8.2, 6.5). |

Hard rules stay: no provider name in `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`, and now also `catalog/`, `notify/`, `export/`. A frontend test adds the same rule for `src/features/` and `src/state/` (section 5.5).

## 3. Shared types (`model/`)

### 3.1 Settings (`model/settings.rs`)

```rust
/// M3 fields stay. `roles` is new (PRD 11.8, proposed). Old JSON reads with
/// an empty map.
pub struct AgentDefaults {
    pub permission_preset: PermissionPreset,
    pub worker_policy: ContextPolicy,
    pub moderator_policy: ContextPolicy,
    pub compact_threshold: u8,
    pub worktree: bool,
    #[serde(default)]
    pub roles: BTreeMap<String, RoleDefault>,   // key: a role preset name of the agent form
}

/// Each `None` keeps the value that the form has with no default.
pub struct RoleDefault {
    pub provider: Option<ProviderId>,
    pub model: Option<String>,     // an ID of list_models; the form drops it when the list lacks it
    pub effort: Option<Effort>,
}

/// Decision 1. Absent or false: the provider never uses an API key.
pub struct ProviderSettings {
    #[serde(default)]
    pub api_key_fallback: BTreeMap<ProviderId, bool>,
}

/// Decision 6. The defaults are in `impl Default`.
pub struct NotificationSettings {
    pub approval: bool,      // default true
    pub agent_error: bool,   // default true
    pub guardrail: bool,     // default true
    pub quiet: bool,         // default false
}
```

"Defaults for new rooms" use the existing `RoomSettings` (the guardrail limits of PRD 7.5). Its `Default` stays the source of the start values.

### 3.2 Views (`model/view.rs`)

```rust
pub struct ProviderStatus {
    /* M1 to M3 fields: id, display_name, install, missing_flags, credential,
       login_command, probe_failed, usable, capabilities */
    #[serde(default)] pub source: Option<CliSource>,      // how discover found the CLI
    #[serde(default)] pub version_tested: Option<bool>,   // None: no version text
    #[serde(default)] pub route: Option<Route>,           // the route of the next agent; None: not usable
    #[serde(default)] pub api_key_fallback: bool,         // the setting of decision 1
    #[serde(default)] pub texts: ProviderTexts,           // from the catalog (section 5)
    #[serde(default)] pub catalog_note: Option<String>,   // why the user file was not used (section 5.3)
}

pub enum CliSource { Override, Setting, Path, Fallback }   // the M1 `FoundBy` as a view

#[derive(Default)]
pub struct ProviderTexts {
    pub preset_help: BTreeMap<PermissionPreset, String>,  // one line for each preset (PRD 6.4, 11.6)
    pub settings_note: Option<String>,   // decision 10 of design-m3 (Claude)
    pub adopt_note: Option<String>,      // decision 11 of design-m3 (Codex)
    pub approval_note: Option<String>,   // the tray note on a command request, when the driver gives none
}

pub struct CapabilityView { /* M3 fields */ pub steer: bool }

pub struct MessageDraft { /* M1 fields */ #[serde(default)] pub urgent: bool }

pub struct DataInfo {
    pub database_path: String,
    pub log_dir: String,
    pub database_bytes: u64,
}

pub enum ExportFormat { Markdown, Json }

pub struct ExportReceipt { pub path: String, pub bytes: u64 }
```

Each type gets the ts-rs derive of AGENTS.md ("Bindings"). `CliSource` replaces no type: `cli_env::FoundBy` stays inside `cli_env` and maps to it.

### 3.3 Events (`events.rs`)

| Constant | Name | Payload |
| --- | --- | --- |
| `ROOM_DELETED` (new) | `room://deleted` | `RoomDeleted { room_id: RoomId }` |
| `PROVIDERS_CHANGED` (changed payload) | `providers://changed` | `ProviderStatus[]` with the new fields |

No new room event kind. A steered input is a transcript row (section 7.7), not a room event.

## 4. Store

### 4.1 No migration

M4 needs no migration. The reasons:

- `messages.urgent` exists since M1 (PRD 10). `deliveries.input_id` holds the input of a steer as it holds the input of a prompt.
- `turn_events.type` is `TEXT` with no `CHECK`. The new type `steered` (section 7.7) needs no schema change.
- The new settings are `app_meta` keys (section 4.3).
- Delete room deletes rows (section 8.3).
- #311 clears one column value (section 13.1).

An issue that finds a need for a migration follows "Parallel work" of AGENTS.md and changes this section in the same PR.

### 4.2 Store API additions

```rust
// store/hub.rs (HubWriter): the hub is the only writer of these rows.
impl HubWriter {
    /// Like claim_deliveries (design 3.3, PRD 7.4 size limit), but only the
    /// `pending` deliveries of the member whose message has `urgent = 1`, in
    /// `seq` order. A paused or closed room, or a removed member, gives an
    /// empty list. The turn limits are not checked: a steer starts no turn.
    pub async fn claim_urgent_deliveries(&mut self, member: &MemberId, input: &InputId)
        -> StoreResult<Vec<(Delivery, Message)>>;

    /// Deletes each row of a `closed` room in one transaction (section 8.3).
    /// `InvalidState` for a room that is not closed. Returns the worktree
    /// paths of its members, for the confirmation text.
    pub async fn delete_room(&mut self, room: &RoomId) -> StoreResult<DeletedRoom>;
}
pub struct DeletedRoom { pub worktrees: Vec<String> }

// store/read.rs: one read transaction, so the export is one consistent snapshot.
impl Store {
    pub async fn room_export(&self, room: &RoomId) -> StoreResult<RoomExport>;
}
/// The rows that the UI shows: room, members (no token hash), messages,
/// routing decisions, room events. No turn, no turn event, no approval input.
pub struct RoomExport { /* section 8.1 */ }

// store/supervisor.rs (#311, section 13.1)
impl SupervisorStore {
    /// Clears the handoff note that waits for the next start of the member
    /// (the note of its newest ended session row when no open row exists).
    /// Returns true when it cleared one.
    pub async fn drop_handoff_note(&mut self, member: &MemberId) -> StoreResult<bool>;
}
```

`delete_room` writes supervisor tables (`turns`, `turn_events`, `sessions`, `approvals`) and hub tables in one transaction. It lives in `store/hub.rs`. `tests/architecture.rs` lists it as the one allowed `DELETE` of supervisor tables outside the supervisor writer.

### 4.3 Settings keys (`store/settings.rs`)

| Key | Type | Read by |
| --- | --- | --- |
| `settings.agent_defaults` (M3) | `AgentDefaults` (with `roles`) | wizard, Add agent |
| `settings.room_defaults` (new) | `RoomSettings` | wizard |
| `settings.providers` (new) | `ProviderSettings` | `cli_env` at each `ready` and `refresh` |
| `settings.notifications` (new) | `NotificationSettings` | `notify` at each event |
| `cli.path.<provider id>` (M1) | path text | `cli_env::discover` |

A missing key gives the `Default`. A value that does not parse gives the `Default` and a warning in the log (no value in the log).

## 5. `providers.json` (PRD 6.3, 11.6, 14; decision 4)

### 5.1 What moves out of Rust and TypeScript source

| Fact | Today | M4 |
| --- | --- | --- |
| Display name, executable name, login command | `ProviderDescriptor` (Rust) | catalog |
| Tested CLI versions | `TESTED_VERSIONS` in `drivers/claude/parser.rs` and `drivers/codex/parser.rs` | catalog. The fixture tests read the catalog: a missing fixture for a tested version still fails (AGENTS.md, "Tests") |
| Fallback model list of Claude Code (PRD 6.3) | none: the list fails closed | catalog, used only when `list_models` fails |
| Preset help, the Claude settings note, the Codex trust note | `PRESET_HELP`, `CLAUDE_SETTINGS_HELP`, `CODEX_TRUST_HELP` in `src/features/agentForm/providerText.ts` | catalog, sent in `ProviderStatus.texts` |

What stays in driver code, and never goes into the catalog:

- Each flag that a driver passes, `required_flags`, `undeclared_flags`, `version_args`, `help_args`. They belong to the code that passes them. A flag in a data file could add `--bare`, drop `--strict-mcp-config`, or select plan mode.
- `route_variables` and `key_variables` (section 6). A data file must not be able to keep a key in an agent process.
- The texts of the parsers (rate limit and login texts of the CLIs).

This answers the "default arguments" of PRD 6.3: the app has no user-editable default arguments (section 17, item 1).

### 5.2 The built-in file

`src-tauri/providers.json`, compiled in with `include_str!`. Schema version 1:

```json
{
  "schema": 1,
  "providers": {
    "<provider id>": {
      "displayName": "…",
      "executableName": "…",
      "loginCommand": "…",
      "testedVersions": ["…"],
      "fallbackModels": [ { "id": "…", "displayName": "…", "isDefault": false, "effortLevels": ["low"] } ],
      "texts": {
        "presetHelp": { "ask": "…", "edit_worktree": "…", "full_auto": "…" },
        "settingsNote": null,
        "adoptNote": null,
        "approvalNote": null
      }
    }
  }
}
```

```rust
// catalog/mod.rs
pub struct Catalog { entries: BTreeMap<ProviderId, ProviderEntry>, pub overlay: OverlayState }
pub struct ProviderEntry {
    pub display_name: String,
    pub executable_name: String,
    pub login_command: String,
    pub tested_versions: Vec<String>,
    pub fallback_models: Vec<ModelInfo>,
    pub texts: ProviderTexts,
}
pub enum OverlayState { Absent, Applied, Ignored(String) }   // Ignored: the reason, for the UI

/// The built-in file. A test proves that it parses; at runtime a failure is
/// `Error::Catalog` and the core start fails with that text.
pub fn builtin() -> Result<Catalog, CatalogError>;
/// The built-in file with the user file of section 5.3 applied.
pub fn load(data_dir: &Path) -> Result<Catalog, CatalogError>;
impl Catalog { pub fn entry(&self, id: &ProviderId) -> Option<&ProviderEntry>; }
```

Rules:

- `serde(deny_unknown_fields)` on each object. An executable name is one path component with no `/`. Each fallback model has at least an `id`. A text is at most 1,000 characters and has no control character but line feed.
- Each factory of the build must have an entry, and each entry must have a factory: a test checks both directions.
- The fallback models are model names in a data file, not in Rust source (AGENTS.md rule). The built-in list holds the aliases that the CLI accepts with `--model` (decision 4). The Codex entry has no fallback list (PRD 6.3).
- The Claude driver uses `fallback_models` only when the `initialize` reply has no model list that the parser can read. The factory gives the list to the driver when it makes it. The log says that the fallback list is in use. The agent form shows "The model list of the CLI could not be read. These models come from the app." when `list_models` says so (section 5.4).

### 5.3 The user file (decision 4)

`<data dir>/providers.json` is optional. The app never writes it and never makes it.

- It may set only `schema` and, for each known provider ID, `fallbackModels`. Each other key, an unknown provider ID, a newer or older `schema` than 1, or bad JSON makes the app ignore the whole file.
- An ignored file gives `OverlayState::Ignored(reason)`, a warning in the log (the reason, not the content), and `ProviderStatus.catalog_note` for each provider. The built-in values apply.
- The core reads the file at start and at each `refresh` (the "Check again" button).
- The rule "a later schema" is: the app reads only the schema versions that it knows. A future app that changes the schema keeps a reader for each older version.

### 5.4 Who reads the catalog

- `lib.rs` loads it at start and gives it to each factory (`ClaudeFactory::new(entry, …)`) and to `ProviderService`.
- `ProviderDescriptor` keeps only the code facts (section 7.2). `cli_env` reads `executable_name`, `display_name` and `login_command` from the entry.
- `list_models` returns `ModelList { models, from_fallback: bool }`. This is a contract change of the M2 command (`docs/design-m2.md`, section 6.6): the UI shows the note when `from_fallback` is true.

### 5.5 The UI

- `providerText.ts` keeps only the status texts that decide on the fields of `ProviderStatus` (`providerShortStatus`, `providerReasons`). The constants `PRESET_HELP`, `CLAUDE_SETTINGS_HELP`, `CODEX_TRUST_HELP` go. The agent form shows `texts.presetHelp[preset]` of the chosen provider, `texts.settingsNote` under the preset select when present, and `texts.adoptNote` on the Existing session tab when present.
- The approvals tray shows the note of the request (the driver gives it, design-m3 5.1). `texts.approvalNote` is a fallback for a request with no note.
- A frontend test (`src/core/providerNames.test.ts`) fails when a non-test file under `src/features/` or `src/state/` has the text `claude` or `codex` (any case) in a string literal or JSX text. Comments are allowed.

## 6. Provider detection, status and the API-key route (PRD 5 (b) to (e), 11.8, 14; decision 1)

### 6.1 What exists (M1 to M3)

`cli_env::ProviderService` probes the login shell one time, builds one `AgentEnv` with all route variables removed, finds each CLI (override variable, setting `cli.path.<id>`, the `PATH` of the probe, the fallback list), runs `--version` and `--help`, checks the flags, and asks the factory for the credential state with the stripped environment. `ready()` runs the credential check again and accepts only `Subscription` (`ProviderError::NoSubscription` else). `ProviderStatus` has the path, the version text, the missing flags, the credential state, the login command, `probe_failed`, `usable` and the capabilities. `list_providers { refresh }` and `providers://changed` exist.

### 6.2 What M4 adds

| Need | Design |
| --- | --- |
| How the CLI was found (PRD 11.8 "detected path") | `ProviderStatus.source` from `FoundBy`. |
| Untested version warning (PRD 14) | `version_tested`: the first `N.N.N` token of the version text, compared with `testedVersions` of the catalog. `Some(false)` shows a warning; it never blocks. The flag check of `--help` stays the gate (PRD 13). |
| The route (PRD 11.8, 5 (d)) | `ProviderStatus.route`: the route that `ready()` would choose now. The member card and the transcript keep showing `SessionReady.route` of the session (M1). |
| The CLI path setting (PRD 5 (b)) | `choose_cli_path { provider }`: the core opens a file panel (section 6.5), checks that the file is executable, writes `cli.path.<id>`, and refreshes. `clear_cli_path { provider }` removes the key. The override variable still wins. |
| Check again | `list_providers { refresh: true }` (exists). The button reads "Check again". It spends no turn (decision 3). |
| The API-key route (PRD 5 (e), 13 M1 row) | Section 6.3. |

### 6.3 The route choice

`ProviderDescriptor` gets `key_variables`: the route variables that carry a key of this provider and that the app keeps on the API-key route. Claude Code: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN` ("Credential states", `docs/drivers.md`). Codex: none. `codex app-server` ignores the key variables (#32), so a Codex key route exists only for a key that `codex login --with-api-key` stored (`account.type: "apiKey"`).

The procedure of `ready(provider)` and of `refresh`:

1. Check with the stripped environment (as today). `Subscription`: the route is the subscription. The environment is the stripped one. Done.
2. `Unknown`: an error as today.
3. Else, when `api_key_fallback` of the provider is off: the M1 errors (`LoginNeeded`, `NoSubscription`). The text names the setting: "Claude Code has no subscription login. Run `claude auth login`, or turn on 'Use my API key' in Settings, Providers." The name comes from the catalog, never from a literal in `cli_env`.
4. Else: build the keyed environment of the provider: the stripped environment plus each variable of `key_variables` that the probe result has. Check again with it. `ApiKey`: the route is the API key, with the keyed environment. Else: `NoCredential` ("no login and no API key", PRD 5 (e)).

Rules:

- The keyed environment goes only to the agents of that provider. `ProviderService::ready` returns it in `ReadyProvider { env, route, … }`, and the factory puts it in `DriverContext.env`. The shared `AgentEnv` stays stripped.
- `DriverContext.route` is the route of step 1 or 4. The positive route check of each driver (PRD 5 (d)) fails the start when the CLI reports another route (`StartCheck::Route`). Thus a settings file with `apiKeyHelper` still fails on the subscription route, and a key route that the CLI does not take fails too.
- The route of a running process does not change. A later login takes effect at the next start or resume of the member.
- The value of a key is never logged, and `Debug` of `AgentEnv` stays a count.
- Login needed is a separate state (PRD 5 (e)). With the opt-in on, a login that expired makes the next start use the key. The member card shows the route "API key" after that start, and the Providers group shows "Route: API key (your subscription login is not found)". This is the cost that decision 1 names.

**Not tested** (`docs/drivers.md`, "Subscription route (#32)", "Not tested"): a turn with a real API key on either CLI. The no-turn checks with a key are tested for Claude Code (`authMethod: "api_key"`) and for a stored Codex key. Live check L5 is optional and needs a key of the owner (section 15.3).

### 6.4 Driver changes for the route

- Claude: the start check reads the `account` object of `initialize`. On `Route::ApiKey` it accepts `apiKeySource` or `tokenSource` present and `subscriptionType` absent, and sends `SessionReady { route: ApiKey }`.
- Codex: on `Route::ApiKey` it accepts `account.type: "apiKey"`.
- Each driver still sends the full launch settings, and still removes nothing else.

### 6.5 File panels

The webview never sends a path that the core writes or runs (section 2). For `choose_cli_path` and `export_room` the core opens the panel with the Rust side of `tauri-plugin-dialog`, off the main thread (`spawn_blocking`). The webview gets no dialog permission: `capabilities/main.json` does not change. A cancel returns `null`.

## 7. Urgent messages: steer (PRD F4, 6.1, 7.1, 7.4, 11.3; decision 8)

### 7.1 What the user gets

- The composer has an Urgent toggle. It is enabled only when the message names at least one recipient, the kind is not `fyi`, and the room is running (decision 8).
- An urgent message to an agent with a running turn reaches that agent inside the turn, when the tool call or the model request in progress ends (PRD F4). It does not stop the work. To stop the work at once, the user clicks Stop turn and then posts.
- An urgent message to an idle agent is a normal delivery: the next turn starts with it.
- The timeline shows the Urgent badge (exists). The transcript of the agent shows the steered input in the turn that took it (section 7.7).
- The help of the toggle: "An urgent message reaches a working agent when its current tool call or model request ends. To stop the work at once, use Stop turn."

### 7.2 Driver contract (`drivers/mod.rs`)

```rust
pub enum DriverEvent {
    /* M1 to M3 values */
    /// Steered inputs that the CLI dropped or refused before the model got
    /// them: the interrupt with `cancel_queued` (Claude), an error result of
    /// `turn/steer`, or a steer with no `userMessage` item at the end of its
    /// turn (Codex, section 7.3). The supervisor returns them to `pending`
    /// with no attempt.
    InputsCancelled { inputs: Vec<InputId> },
}

pub enum DriverError {
    /* M1 to M3 values */
    /// The driver knows before the write that no turn can take the steer:
    /// no running turn, a step of the driver (a compaction), or a turn that
    /// is ending. Nothing reached the CLI. Not a failure of the member. A
    /// refusal of the CLI after the write is `InputsCancelled`.
    NotSteerable(&'static str),
}

pub struct ProviderDescriptor {
    pub id: ProviderId,
    pub version_args: &'static [&'static str],
    pub help_args: &'static [&'static str],
    pub required_flags: &'static [&'static str],
    pub undeclared_flags: &'static [&'static str],
    pub route_variables: &'static [&'static str],
    pub key_variables: &'static [&'static str],   // section 6.3
}   // display_name, executable_name, login_command move to the catalog (section 5)

pub struct DriverContext { /* M1 fields */ pub route: Route }   // section 6.3
```

Rules of `steer(input)`:

- The supervisor calls it only while a turn of the member runs: after `TurnStarted` and before its `TurnCompleted`, also in a turn of the CLI (#195). Never in a compaction step, a handoff step, an apply step, a first turn, or while a permission request of the member is open.
- It returns after the write, with no wait for a reply of the CLI, as `interrupt` does (design-m3 5.1), so a dropped call cannot leave the input in an unknown state. It returns `NotSteerable` when the driver knows before the write that no turn can take it (no running turn, a step of the driver, a turn that is ending), and `Unsupported` when `capabilities().steer` is false. A refusal that comes later from the CLI (a Codex error result of `turn/steer`) is an `InputsCancelled` for that input.
- Each input that `steer` accepted ends exactly one time: in the `inputs` of a `TurnCompleted` (the running turn, or on Claude Code the next turn), in an `InputsCancelled`, or with `Exited`.
- A steered input "starts" when the CLI gives it to the model: Claude `command_lifecycle` `started` (or the `uuid` in `user_message_uuids` of a `result`); Codex, the `userMessage` item of the input in the turn. This is the "started" of PRD 7.4 (section 17, item 5).
- `interrupt` cancels each steered input that did not start (PRD 6.1, AGENTS.md). The driver reports them with `InputsCancelled` before the `TurnCompleted` of the stopped turn.
- `Capabilities.steer` becomes `true` for both real drivers. `CapabilityView.steer` carries it to the UI.

### 7.3 What each CLI does

| Fact | Claude Code | Codex | Source |
| --- | --- | --- | --- |
| The mechanism | A further user message line with a `uuid`, while a turn runs. No `priority` member. | `turn/steer {threadId, expectedTurnId, input}`. Never a second `turn/start`. | #5, #10: tested on 2.1.335 and 0.158.0 |
| When the model gets it | At the next tool boundary of the running turn. A running tool is not stopped. | When the model request or the tool call in progress ends, in the same turn. | #5, #10: tested |
| A turn with no later tool boundary | The CLI holds the input and runs it as a new turn right after the running turn: `TurnStarted` with a new ID, then `TurnCompleted { inputs: [it] }`. | One `turn/completed` for the turn; the text came as a second `userMessage` item after a text item. | #5: tested. #10 run 3: tested with a short text; a long text stream **not tested** |
| No active turn | The line becomes a queued input that runs as the next turn. The supervisor never writes it then (7.2 rule). | `-32600 no active turn to steer`: `InputsCancelled` (the driver knew no turn: `NotSteerable`). | #5, #10: tested |
| A wrong turn | Not possible: the CLI has one queue. | `-32600 expected active turn id …`: `InputsCancelled`. | #10: tested |
| A compaction turn | The driver never steers in a step (7.2). | `activeTurnNotSteerable`: `InputsCancelled`. | Codex: schema only, **not tested** |
| The interrupt with a queued steer | `cancel_queued: true` gives `command_lifecycle` `cancelled` for the input: `InputsCancelled`. | A steer whose `userMessage` item did not come before `turn/completed`: the driver sends `InputsCancelled`. Whether Codex keeps such a text in the thread for the next turn is **not tested** (L2). | #5: tested. Codex: L2 |
| Two steers in one turn | **Not tested** (L1) | **Not tested** (L2) | |
| A steer while a permission request waits | **Not tested**; the supervisor does not do it (7.2) | The deny reason is sent as a steer after `decline` (#12, tested one time); a steer while a request is open: **not tested**; the supervisor does not do it | |
| A steer in a turn of the CLI (#195) | **Not tested** (L1) | Not applicable: Codex starts no turn by itself | |
| The match of a steer to its item | `uuid` of the line, `command_lifecycle` | `clientUserMessageId` of `turn/steer` (schema) on the `userMessage` item: **not tested** (L2). If it does not come back, the driver matches by order and text, and keeps the deny-reason steers of M3 apart by their text. | |
| Current CLI versions | 2.1.341: **not tested** (L1) | 0.177.4: **not tested** (L2) | |

The Claude parser has the steered inputs since M1 (`StreamParser::on_steer`, the fixtures `turn-control/steer-tool`, `steer-text`, `steer-priority-now`; `docs/design.md`, section 5.4). The Claude driver writes the line and calls `on_steer`; the M3 driver returns `Unsupported` today.

### 7.4 The hub

- `post_message` with `urgent: true` (the human only; the bus sends `urgent: false` always). The hub refuses, with `InvalidArguments` and a text for the composer: an empty `to` ("an urgent message needs a recipient"), the kind `fyi`, a room that is not `running`. Else the message is stored with `urgent = 1` and routed by rule 3 of PRD 7.2 as each message.
- After the commit, the hub calls `SupervisorLink::urgent(member)` for each agent delivery of the message, after the `wake` of M1.
- `HubCommand::ClaimUrgent { member, input, reply: Reply<Claim> }` calls `claim_urgent_deliveries`. The batch has `items` only: `roster`, `brief` and `you` are `None`, and `finish_revs` writes nothing for it. The revisions reach the agent in its next delivery turn (design-m2 7.1, design-m3 8.5).
- The deliveries of the batch are `in_turn` with the input ID of the steer. `FinishInputs` treats them as each other input (design 3.3).
- A steer starts no turn. It does not count against "turns per agent per hour" or the room turn budget, and takes no turn slot (PRD 7.5). The Claude turn that runs a held steer (7.3) is a turn of the agent: it counts as each turn counts (`turns_counted`, PRD 7.5).
- Depth: a message that the agent sends later in that turn gets the highest depth of the turn inputs plus one (PRD 7.1). The urgent message of the human has depth 0.

```rust
pub trait SupervisorLink { /* M1 to M3 */ fn urgent(&self, member: MemberId) {} }
pub enum HubCommand { /* M1 to M3 */
    ClaimUrgent { member: MemberId, input: InputId, reply: Reply<Claim> },
    DeleteRoom { room: RoomId, reply: Reply<DeletedRoom> },   // section 8.3
}
```

### 7.5 The steered input text

`supervisor/turn_input.rs`:

```rust
pub fn render_steer_input(batch: &TurnBatch, marker: &TurnMarker) -> String;
```

Template `templates/steer_input.txt`. The frame follows the marker rules of design 4.2 and PRD 7.4, so the reference parser reads it:

```
[marker M] [room "billing"] 1 urgent message for you ("impl"). The human sent it while you work. Read it now; continue or change your work as it says.

<<<M #57 from "human" (the human)>>>
<body>
<<<M end #57>>>

Reply with the send tool if a reply is needed.
```

The protocol card does not change: the card already says that each input has this frame.

### 7.6 The supervisor

New hook files `supervisor/machine/steer.rs` and `supervisor/actor/steer.rs` (wave 0 makes them with stubs and the dispatch, as in design-m3 6.3). New inputs and effects:

```rust
pub enum MemberCommand { /* M1 to M3 */ Urgent }
pub enum Input { /* M1 to M3 */
    Urgent,
    UrgentClaimed(InputId, Option<TurnBatch>),   // None: nothing to claim, or held
    Steered(InputId, DriverResult<()>),
}
pub enum Effect { /* M1 to M3 */
    ClaimUrgent(InputId),
    Steer(InputId, String),            // the rendered text; Debug shows only the length
    DropHandoffNote,                   // #311, section 13.1
}
```

`SteerPart` (the state of `steer.rs`): `want: bool` (an `Urgent` came while a steer call was open or the member could not steer), `call: Option<InputId>` (one claim or steer call at a time), `steered: BTreeSet<InputId>` (accepted, not ended).

| State | Input | Next | Effects |
| --- | --- | --- | --- |
| `running` (a delivery turn or a turn of the CLI; no stop asked; no open request; `steer` capability; no `call`) | `Urgent` | `running` | `ClaimUrgent(new id)`; `call = id` |
| `running` with a `call` | `Urgent` | same | `want = true` |
| `needs_approval`, a step, `starting`, `held`, stop asked | `Urgent` | same | `want = true`. Each change back to plain `running` with `want` gives `ClaimUrgent` |
| `idle` | `Urgent` | as `Wake` (M1) | The normal claim takes the urgent delivery |
| `error`, `stopped` | `Urgent` | same | None |
| `running` | `UrgentClaimed(id, Some(batch))` | `running` | `Steer(id, render_steer_input(..))` |
| `running` | `UrgentClaimed(id, None)` | `running` | `call = None`; `want` gives a new claim |
| not `running` (the turn ended during the claim) | `UrgentClaimed(id, Some(_))` | same | `FinishInputs([id], Retry { count_attempt: false })` |
| any | `Steered(id, Ok)` | same | `steered += id`; `Transcript(steered row)`; `call = None` |
| any | `Steered(id, Err(NotSteerable \| Unsupported \| TurnRunning))` | same | `FinishInputs([id], Retry { count_attempt: false })`; `call = None` |
| any | `Steered(id, Err(Timeout))` | same | As `Ok`: the line can be written. The driver ends the input (7.2 rules) |
| any | `Steered(id, Err(Exited))` | as the M1 exit row | the input joins the inputs of the turn: the exit rules decide its attempt |
| `running` | `TurnCompleted { inputs }` with each `steered` input in `inputs` or none steered | as M1 to M3 | M1 effects; `steered -= inputs` |
| `running` | `TurnCompleted { inputs }` with a `steered` input not in `inputs` | `running` ("steer held") | M1 effects of the ended turn; the member does not claim. The next `TurnStarted` is the turn of the held input (Claude, 7.3) |
| "steer held" | `TurnStarted { id }` | `running` | `BeginTurn(id, trigger: Delivery, input: the steered text)` |
| any | `InputsCancelled { inputs }` | same; "steer held" with no input left gives `idle` | `FinishInputs(inputs, Retry { count_attempt: false })`; `steered -= inputs` |

- "Stop turn" (design-m3 10.2): the deliveries of the stopped turn that started go to `done`. The steered inputs that did not start come back as `InputsCancelled` and go to `pending` with no attempt (PRD 7.4). They then start the next turn of the member as normal deliveries (decision 8).
- The deliveries of a held steer (a held input on Claude) stay `in_turn` until their turn ends. A crash resets them to `pending` (AGENTS.md startup rule).
- The termination property of the machine (design 4.2) runs with `Urgent`, `UrgentClaimed`, `Steered` and `InputsCancelled`.
- The actor renders the text, writes the transcript row and calls `driver.steer` on the normal call path: no turn call is pending while a turn runs.

### 7.7 Transcript

A steer adds one turn event of type `steered` to the running turn, with `{ "inputId": …, "text": … }`. The text is the rendered input, as `turns.input` holds the input of a turn. The drawer shows it like the folded input of the turn, labelled "Urgent message". A held steer that runs as its own turn has its text in `turns.input` and no `steered` row.

### 7.8 Interplay

| With | Rule |
| --- | --- |
| Approvals | No steer while a request is open; `want` waits for the answer. The deny reason of Codex stays a driver steer (M3) and is not a delivery. |
| Compaction, handoff, apply steps | No steer. The urgent delivery stays `pending` (PRD 8.4) and goes in the next turn. |
| Pause, turn limits, rate limit | A paused room gives no urgent claim. A turn limit or a rate-limit hold makes the member `held`: no steer. A steer into a running turn is not stopped by a turn limit, because it starts no turn. |
| Stop turn | Section 7.6. |
| Moderator | An urgent message needs a recipient, so it never needs routing. The human can name the moderator. |
| Edit (design-m3 10.1) | No effect: a steer does not apply settings. |

## 8. Export and delete room (PRD 11.8, 12; decisions 5 and 7)

### 8.1 Content

Decision 5: the export holds what the room timeline shows. It holds no transcript.

| Part | Fields |
| --- | --- |
| Room | name, brief, repo path, base branch, state, guardrail settings, created time |
| Members | name, role, kind, moderator flag, provider, model, effort, permission preset, branch, joined seq, removed time. No token hash, no session ID, no `status_json`. |
| Messages | seq, from name, to names, kind, body, reply to, depth, urgent, routing state, created time |
| Routing decisions | seq, decided by name, action, to names, note, time |
| Room events | the kind and the payload of `RoomEventView`, at seq, time |
| Header | `format: "aichatrooms.room-export"`, `version: 1`, the app version, the export time |

Rules:

- No token, token hash, environment value, approval input, transcript row, or output of the "Never log" list of `docs/drivers.md` goes into an export (PRD 12).
- JSON: one object with the parts above. Field names in camelCase, as the bindings.
- Markdown: a heading with the room name and the brief, a member table, then each message as `### #41 "impl" to "reviewer" (task)`, its body in a fenced block whose fence is one backtick longer than the longest backtick run of the body, and each room event and decision as one italic line at its seq. A name is written with the quoting of PRD 7.4.
- The core writes the file to a temporary name in the same folder, then renames it. Mode 0600.

### 8.2 Commands

- `export_room { roomId, format }` → `ExportReceipt | null`. The core opens the save panel (section 6.5) with the name `<room slug>-<YYYY-MM-DD>.md` or `.json`, reads `room_export`, writes, and returns the path. `null`: the user cancelled.
- `export_room_to(core, room, format, path)` is the plain function under the command. Tests call it with a temporary path. It is not a command.

### 8.3 Delete room (decision 7)

- `delete_room { roomId }` → `null`. Only a `closed` room (`InvalidRoomState` else). The hub runs `DeleteRoom`: it asks the supervisor to forget the actors of the room (`SupervisorLink::forget_room`, which waits until each actor of the room is gone), then calls `delete_room` of the store, then emits `room://deleted`.
- Worktrees stay on disk (PRD 8.7). The confirmation lists them: "Delete the room "x"? The app removes its messages, transcripts and approvals. The worktrees stay on disk: <paths>." The worktree delete of M2 stays a separate action of each member, before the delete.
- The `child_processes` rows of the room's members with an end time are deleted. A row with no end time stays for the startup sweep.

## 9. The settings page (PRD 11.8)

The page keeps one column of groups. Wave 0 splits `SettingsPage.tsx` into one component for each group (section 14.3), so that parallel issues do not edit one file.

| Group | Content | Commands |
| --- | --- | --- |
| Providers | For each provider: name, status line, path with its source ("found on your PATH", "set in Settings", …), Choose CLI… and Use automatic, version with the untested warning, login state with the login command, route, the toggle "Use my API key when there is no subscription login" (decision 1) with its warning, the probe warning, the catalog note. One "Check again" button. | `list_providers`, `choose_cli_path`, `clear_cli_path`, `get_provider_settings`, `set_provider_settings` |
| Defaults for new agents | M3 values. New: for each role preset, the provider, the model (from `list_models` of that provider) and the effort (the levels of the model). | `get_agent_defaults`, `set_agent_defaults`, `list_models` |
| Defaults for new rooms | The guardrail limits of PRD 7.5, with the ranges of the room settings dialog. | `get_room_defaults`, `set_room_defaults` |
| Notifications | Four toggles (decision 6) and "Send a test notification". | `get_notification_settings`, `set_notification_settings`, `send_test_notification` |
| Data | The database path and size, the log folder, "Show in Finder" for each, and Export room (a room select and the two formats). | `get_data_info`, `reveal_data_dir`, `export_room` |

Rules:

- A change of a default changes no agent and no room that exists (PRD 11.8).
- The wizard and Add agent fill a new agent from `roles` of the role preset: provider, then model (kept only when `list_models` has it; else the provider default and the note "The default model is no longer offered"), then effort (kept only when the model has the level).
- The wizard fills the guardrails of a new room from `room_defaults`.
- "Show in Finder" uses the Rust side of `tauri-plugin-opener` (`reveal_item_in_dir`). The webview gets no opener permission.

## 10. Notifications (PRD 7.5, 11.8; decision 6)

### 10.1 Design

- `notify::Notifier` wraps the `EventSink` of the core: it passes each `UiEvent` on, then gives it to `rules::decide`. The rules keep a small state (the last quiet flag of each room, the last state of each member, the open approvals) and return `Option<Notice>`. No hub or supervisor change.
- `desktop.rs` sends the notice with the Rust side of `tauri-plugin-notification`. It asks for the permission of the OS one time, at the first notice or at "Send a test notification".
- A notice goes out only when the main window is not focused. When it is focused, the badges of the UI show the same facts.

| Kind | Trigger | Text |
| --- | --- | --- |
| Approval needed | `approval://changed` with a new open request | `"<room>": "<agent>" needs approval` |
| Agent error | `member://changed` to `error` from another state | `"<room>": "<agent>" stopped with an error` |
| Guardrail hit | `room://event` `DepthCapped`, `TurnLimitHit`, or `Paused` with the reason "turn budget" | `"<room>": a guardrail held a message` and the kind |
| Room quiet | `room://changed` with `quiet` from false to true | `"<room>" is quiet` |

Rules:

- A notice holds no message body, tool input, path, model output or token. It holds only the room name, the agent name and the kind (decision 6).
- At most one notice for each room and kind in 10 s. More events in that time make one notice with a count ("3 approvals wait").
- A click on a notice brings the app to the front (the macOS default). Opening the room from the click is **not tested** with the plugin and is not in M4.
- Each kind has its toggle in the settings. "Send a test notification" sends one notice with the text "Notifications work", also when the window is focused.

**Not tested:** a notice of a bundle with an ad-hoc signature on macOS 27, and the permission prompt text. Live check L3 looks at both (owner step, no turn).

## 11. Installer and release build (PRD D4, D5, 5 (a), (f), 14; decision 2; #33)

### 11.1 The release build

- `pnpm release:mac` runs `tauri build --bundles app,dmg --target aarch64-apple-darwin -- --locked` with the release profile. `pnpm bundle` stays the debug build of CI.
- The version is `version` of `src-tauri/Cargo.toml`. `tauri.conf.json` has no `version` key, so Tauri reads Cargo. The release workflow fails when the tag `v<version>` differs.
- Apple silicon only for v1 (the machine of the owner). A universal build is a later change of one flag and a second Rust target.
- `.github/workflows/release.yml`: on a tag `v*` and by hand. One macOS job: install, `pnpm check:ci`, `pnpm release:mac`, a smoke test (11.3), then a draft GitHub release with the `.dmg` and `SHA256SUMS`. A person installs the draft and publishes it.
- Signing (decision 2): the job signs with a Developer ID and notarizes only when the secrets `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` are set. Else it signs ad hoc (`signingIdentity: "-"`). An empty secret is not exported: an empty identity would replace `-` (vibe-code `app.md`, section 8).
- No App Sandbox (PRD 5 (f)). The hardened runtime comes with a Developer ID signature; the app needs no entitlement for it as far as the vendor documentation says. The app starts native CLIs and no JIT runtime of its own. **Not tested** (L6, only with decision 2 (a)).
- No automatic updater in v1. An updater needs a signing key that cannot be replaced (vibe-code `app.md`, "Warnings").
- Linux: CI keeps `build` and `build:rust`. The new plugins build on Linux. No Linux package.

### 11.2 The Finder launch (#33)

The product rules of #33 are in the code since M1 (`cli_env`: the probe, the discovery order, the stripping after the probe, the working directory of each agent). What stays open is the evidence:

- A double-click in Finder. The spike used `env -i open` and launchd.
- A first start of a downloaded app: quarantine and Gatekeeper.
- A Tauri app with a window, and the release data directory.
- A working directory in Documents, Desktop or Downloads: the folder prompt of macOS.
- A Developer ID signature (only with decision 2 (a)).

Live checks L3, L4 and L6 (section 15.3) give this evidence. #33 closes with L3.

The README gets an "Install" section: download the DMG, drag the app to Applications, the first start (with an ad-hoc signature: System Settings, Privacy & Security, Open Anyway), the CLIs and their logins, and the folder prompt text of `docs/drivers.md`, "What the product must do", item 6.

### 11.3 The smoke test

The release job starts the built app as the user would, with no shell environment, and a temporary data directory: `/usr/bin/env -i /usr/bin/open -n --env AICHATROOMS_DATA_DIR=<tmp> <app>`. It waits at most 60 s for the line "the core is ready" in `<tmp>/logs/aichatrooms.log` (section 12), then quits the app with `osascript -e 'quit app "AI Chatrooms"'`, and checks that no process of the app is left (by the pid that the log line holds, never by name). The test starts no agent and no CLI turn. `open --env` is from the macOS manual; the job checks that the variable reached the app (the log line holds the data directory). **Not tested** before the job runs.

## 12. Rotating log files (#231, PRD 12)

- Folder: `<data dir>/logs/`, mode 0700. File: `aichatrooms.log`, mode 0600. A debug build uses `.dev-data/logs/`. A test never uses the data directory.
- Rotation by size: before a write would make the file larger than 10 MiB, the writer renames `.log.4` away (deleted), `.3` to `.4`, …, `.log` to `.log.1`, and opens a new `.log`. At most 5 files, 50 MiB.
- One write for each event, with no buffer, so the last lines before a crash are on disk (vibe-code `app.md`, section 7). A `Mutex<File>`. No colour codes.
- The file layer has the same filter as standard error (`RUST_LOG`, default `info`, the `rmcp` cap). The content rules of `logging.rs` apply unchanged, because both layers get the same events.
- `run` resolves the data directory before it starts the logging. When the folder cannot be made, the file layer is off and standard error gets one warning.
- The first line of each start: "the core starts", with the app version, the data directory and the pid. The line "the core is ready" holds the pid (section 11.3).
- The watchdog process (the same binary) writes no log file. Its errors stay on its standard error.
- No new dependency: `logging/rotate.rs` is about 150 lines with its tests.

## 13. Carried-over bugs and #293

### 13.1 #311: Start fresh with no open session gets an old handoff note

- A Start fresh with no open session row gives `Effect::DropHandoffNote` before its `StartFresh` effects. The actor calls `drop_handoff_note(member)`. Then `start_facts` finds no waiting note, also after a stop of the core.
- The note of the ended row is cleared, not moved: the user chose a fresh start, and no UI shows old notes. This is an engineering choice with no migration.
- A failed write gives `EffectFailed(DropHandoffNote)` with the backoff of design 4.2; `StartFresh` waits for it.
- The same issue makes `ready_owed` (design-m3 15, P2-6) one slot for each session row (a map by vendor ID), and corrects the effect order of design-m3 6.4 for Start fresh to the order of the code (`DropDriver` first), in the design text.

### 13.2 #307: a turn that the CLI starts during a step

- P2: a `TurnStarted` that the machine did not ask for, during a compaction step, a handoff step or an apply step, is a turn of the CLI. The step keeps its flag. The machine writes `BeginTurn(id, trigger: Cli)` and, at its `TurnCompleted`, `EndTurn` and `FinishInputs(Done)` for its `inputs` (the M1 rules of a turn of the CLI). The step ends by its own result, as before. The rows go into `machine/context.rs` (compaction, handoff) and `machine/session.rs` (apply).
- The fix is defensive. A live check that provokes such a turn needs a background task that ends during `/compact`; it is not cheap and is not planned. The case stays **not tested** on the real CLIs. The machine property test of PR #305 removes its avoidance of the input.
- P3: a turn of the CLI before the first turn of a resumed session. One line in `docs/drivers.md` (issue 0.3): no recording shows a turn of the CLI right after a resume; if one comes, the machine takes it as the first turn.

### 13.3 The items of #293

| Item | Place |
| --- | --- |
| Size limits: the role and the prompt (`create_room`, `add_member`, Edit), the brief, the keep text of a compaction, the instructions of an adopted session | **M4**, issue 2.1. Limits in `hub/validate.rs` and the commands: role 200 characters, prompt and brief 32 KB (the body limit), keep text 4 KB. The error names the field and the limit. No cut in the renderer. |
| The tray: bidi isolation of the working directory and of file paths | **M4**, issue 4.2 (a path can hide its real end with bidi characters) |
| `settingsOf` trims the prompt and the role | **M4**, issue 4.2 (the UI must not change user text) |
| `MACHINE_PROPERTY_CASES` is not in AGENTS.md | **M4**, issue 0.3 |
| Codex 0.177.4 output kinds with no fixture (`deprecationNotice`, `warning`, `thread/goal/cleared`, `contextCompaction` items) | **M4**, the live test 5.2 records them from a thread of the app (not the adopted thread with history) |
| The scrub of the live tests keeps the path of the throwaway folder of the owner step | **M4**, issue 5.2 (it adds a scrub rule, because 5.2 writes fixtures) |
| Fake: `describe_session` tied to the list capability; permission events in three `Event` step forms; module doc wording; one model only | Later (test code; no wrong product behaviour) |
| Claude driver: a test of the full-queue branch of `queue_line`; `stop_pending` in `end_turn`; two `idle_session()` calls | Later |
| Codex: a test of the `decline` from the too-long arm; two answers to a repeated request id | Later (Codex does not repeat an id in any record) |
| `hub/lifecycle.rs`: a test of the `Conflict` map | Later |
| A handoff turn that hits a rate limit sets no hold | Later (costs one failed delivery turn) |
| The keep text lives only in memory; it is dropped with no notice when a Compact becomes a restart | Later |
| The tray: an `A` after a key release outside; the busy check test; styled markers; "Last line" of a long line; `approval_owner` test cases | Later |
| The drawer: focus of the text boxes; `boxText` and spaces; focus behind the drawer; `inert` at 720 px | Later (accessibility; one UI issue after v1) |
| A bounded automatic retry of an adopted resume that is `SessionBusy` (#311, PR #309); the live check of the "not tested" items of the Codex 0.177 service | Later. The manual Retry works. The check needs the TUI of the owner. |
| The oversize deny on the real CLI; what Claude sends when it cancels a written prompt behind its own turn | Later (expensive to provoke; section 14.2 of `docs/drivers.md`) |
| Fake describe/one model, scenario assertion gaps of PR #303 | Later |
| The C7 wait of 5 s; the Claude window `None` in the first turn; the revoke race (owner accepted); the property case count; the composer and Stop turn items for #282; the checks for #284 and #285; the claude 2.1.341 fixtures; the non-Unicode group variable; `FirstTurn::Handoff.room_name`; the tray row on `NotAnswerable` | Close: done in M3 or accepted. Issue 0.3 checks each "done" against `develop` before it closes #293 |
| The two decisions recorded in design-m3 (8.2 threshold after Resume, 10.1 batch values) | Close, unless the owner objects |

## 14. UI boundary

### 14.1 Commands

| Command | Arguments | Returns | Area |
| --- | --- | --- | --- |
| `post_message` (changed) | `{ roomId, draft: MessageDraft }` with `urgent` | `PostReceipt` | rooms |
| `list_models` (changed) | `{ provider, refresh }` | `ModelList` (`models`, `fromFallback`) | providers |
| `choose_cli_path` | `{ provider }` | `string \| null` | providers |
| `clear_cli_path` | `{ provider }` | `null` | providers |
| `get_provider_settings` | none | `ProviderSettings` | providers |
| `set_provider_settings` | `{ settings }` | `ProviderStatus[]` (after a refresh) | providers |
| `get_agent_defaults`, `set_agent_defaults` (changed type) | | `AgentDefaults` with `roles` | settings |
| `get_room_defaults` | none | `RoomSettings` | settings |
| `set_room_defaults` | `{ settings }` | `null` | settings |
| `get_notification_settings` | none | `NotificationSettings` | notify |
| `set_notification_settings` | `{ settings }` | `null` | notify |
| `send_test_notification` | none | `null` | notify |
| `get_data_info` | none | `DataInfo` | data |
| `reveal_data_dir` | `{ which: "database" \| "logs" }` | `null` | data |
| `export_room` | `{ roomId, format: ExportFormat }` | `ExportReceipt \| null` | data |
| `delete_room` | `{ roomId }` | `null` | data |

Each new command follows "Commands" of AGENTS.md: one line in `command_list.rs`, the area file, `src/core/commands.ts`. New areas `data.rs` and `notify.rs` add their two lines to `commands.rs`.

### 14.2 Events

`room://deleted` (new): the reducer removes the room, its members, messages and events, and leaves the room view when it shows that room. `providers://changed`: the new fields.

### 14.3 Component contracts

```ts
// src/features/settings/ — one file for each group; SettingsPage.tsx only mounts them.
type ProvidersGroupProps = {
  statuses: ProviderStatus[];
  settings: ProviderSettings;
  onCheckAgain(): Promise<void>;
  onChooseCli(provider: string): Promise<void>;
  onClearCli(provider: string): Promise<void>;
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
};
type AgentDefaultsGroupProps = {   // the M3 group, plus roles
  defaults: AgentDefaults; providers: ProviderStatus[];
  loadModels(provider: string): Promise<ModelList>;
  onSave(next: AgentDefaults): Promise<void>;
};
type RoomDefaultsGroupProps = { defaults: RoomSettings; onSave(next: RoomSettings): Promise<void> };
type NotificationsGroupProps = {
  settings: NotificationSettings;
  onSave(next: NotificationSettings): Promise<void>;
  onTest(): Promise<void>;
};
type DataGroupProps = {
  info: DataInfo; rooms: RoomSummary[];
  onReveal(which: "database" | "logs"): Promise<void>;
  onExport(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;
};
// src/features/composer/
type ComposerProps = { /* M3 */ roomRunning: boolean };   // Urgent toggle rules of 7.1
// src/features/roomSettings/
type RoomActionsProps = { /* M2 */ onExport(format: ExportFormat): Promise<ExportReceipt | null>;
                          onDelete(): Promise<void> };   // Delete only for a closed room
```

The UI holds no source of truth: each group reads the core after each save, and `providers://changed` replaces the statuses.

## 15. Testing plan

The M1 to M3 sets stay. New and changed sets:

| Test set | Where | What |
| --- | --- | --- |
| Catalog | `catalog/` | The built-in file parses; each factory has an entry and each entry a factory; each overlay rule of 5.3 (unknown key, unknown provider, other schema, bad JSON: ignored with a reason; good file: applied); no text over the limit |
| Provider service | `cli_env/service.rs` | `source`, `version_tested`, the route procedure of 6.3 with stand-in CLIs (each branch, the opt-in off and on, a keyed environment only for its provider, `Debug` shows no value), `choose_cli_path` checks (a stand-in panel), `clear_cli_path` |
| Drivers | `tests/claude_driver.rs`, `tests/codex_driver.rs` | Steer from fixtures: Claude 2.1.341 and Codex 0.177.4 recordings of L1 and L2; `InputsCancelled` at an interrupt; `NotSteerable` for each Codex error; the route check on `ApiKey` |
| FakeDriver | `drivers/fake.rs` | Steps `SteerResult(Result)`, `TakeSteer` (the next `TurnCompleted` lists it), `HoldSteer` (the input gets its own turn), `CancelSteer` |
| Machine | `supervisor/machine/steer.rs` | One test for each row of 7.6; the rows of #307 and #311 |
| Supervisor with FakeDriver | `tests/supervisor_steer.rs` | A steer into a running turn; a held steer; a stop with a held steer; a steer refused at the end of the turn; no steer in a step, in `needs_approval` (it follows the answer), in a paused room |
| Hub | `tests/hub_urgent.rs` | The urgent refusals of 7.4; the claim takes only urgent deliveries; no revisions in the batch; `DeleteRoom` (a running room refused, the rows gone, `room://deleted`, the actors forgotten); the size limits |
| Turn input | `supervisor/turn_input.rs` | The exact steer text; the reference parser reads it |
| Export | `export/` | Each part of 8.1; no token hash in the JSON; the fence rule; an empty room; a room with a removed member |
| Notify | `notify/rules.rs` | Each trigger; no notice when focused; the 10 s merge; each toggle; no body or path in a notice |
| Log files | `logging/rotate.rs` | Rotation at the limit; 5 files at most; modes 0600 and 0700; a failed folder turns the layer off; the content of the capture test is also in the file |
| Property test | `tests/hub_property.rs` | New operations: an urgent post while a turn runs, a steer that the fake takes, holds or cancels, a stop with a held steer, a crash with a steered input. Each delivery ends `done` or `failed`; `seq` has no gap |
| UI | `src/**/*.test.ts(x)` | The provider name test (5.5); each settings group; the Urgent toggle rules; the steered row of the drawer; `room://deleted`; Delete room only when closed |
| Scenario | `tests/m4_scenario.rs` | 15.1 |
| Live | `tests/live_m4.rs` | 15.2 |

### 15.1 The M4 scenario (FakeProvider)

The real core in a temporary directory, `FakeProvider` agents on the HTTP bus.

1. **Defaults.** Set agent defaults (preset Ask, a role default of `reviewer` with a model of the fake) and room defaults (depth cap 5). Create a room with the wizard input of the UI test helper: the new `reviewer` agent has Ask and the model; the room has depth cap 5. Change the defaults again: the existing agent and room do not change; the next new agent takes the new values (PRD 13 M4 "done when", part 2).
2. **Steer.** The fake starts a long turn of `impl`. The human posts an urgent message to `impl`: `ClaimUrgent`, `steer` with the steer text, the delivery `in_turn`, the transcript row `steered`; the fake takes it; the turn ends with both inputs `done`. Again with `HoldSteer`: a second turn starts with the input. Again, then Stop turn: the fake cancels the steer; the delivery goes `pending` and starts the next turn.
3. **No steer in a step.** Compact `impl` and post an urgent message during the step: no `steer` call; the next turn takes it.
4. **Export.** Export the room with `export_room_to` in both formats: the files parse (JSON) or match the heading and fence rules (Markdown); no token hash, no transcript text (PRD 13 M4 "done when", part 3).
5. **Delete.** A running room refuses the delete. Close the room and delete it: no row of the room is left in any table; `room://deleted` came; a second room still runs.
6. **Notifications.** With a recording notifier and the window "not focused": an approval of the fake gives one notice with no body.

### 15.2 The live test (`tests/live_m4.rs`)

Only with `AICHATROOMS_LIVE_TESTS=1`, one test at a time, the cheapest model of each provider, effort `low`, a hard cap of 8 real turns.

| Step | What | Real turns |
| --- | --- | --- |
| 1 | A room with one Claude and one Codex agent on Full auto, in a throwaway git folder. The first turns | 2 |
| 2 | Ask each agent to run `sleep 20` and then reply with the word `ALPHA`. Five seconds after `TurnStarted`, post an urgent message "Reply with BRAVO, not ALPHA". The turn of each agent ends with both inputs `done`, and the reply holds `BRAVO` (an agent can ignore it: #10 run 1; the test then records the miss and passes on the `done` inputs) | 2, or 3 when Claude holds the steer |
| 3 | Export the room in both formats to the output folder | 0 |
| 4 | Record fixtures of each new output kind (13.3) | 0 |

About 4 to 6 real turns. The test prints its count, checks that no process it started is left, and that the settings files of the CLIs did not change.

### 15.3 Live checks before code (wave 0, issue 0.2; and wave 5)

Each check runs only when the owner approves. Results go into `docs/drivers.md`, section "M4 live checks". L1 and L2 run with a small `tests/live_m4_checks.rs` through the M3 drivers plus a raw write (the M3 pattern of `live_m3_checks`), on the subscription login, in throwaway git folders.

| # | Check | Why | Real turns | Owner step |
| --- | --- | --- | --- | --- |
| L1 | Claude 2.1.341: a steer at a tool boundary of a `sleep` turn; a second steer in the same turn; a steer into a text-only turn (held as the next turn: `started`, new `system/init`, `user_message_uuids`); an interrupt with a held steer (`cancelled`); a steer during a turn of the CLI is left out (needs a background task, 3 more turns) | 7.3 rows on the current version | 3 | No |
| L2 | Codex 0.177.4: `turn/steer` with `clientUserMessageId` (does the `userMessage` item carry it?); two steers in one turn; a steer, then `turn/interrupt` before the step ends (is the text in `thread/read` of the thread? does the next turn see it?); `activeTurnNotSteerable` with a steer during `thread/compact/start` (one compaction step) | 7.3 rows; the match rule; the cancel rule | 3 and 1 compaction step | No |
| L3 | The real app, release build with an ad-hoc signature, as a DMG that the owner downloads from the draft release (quarantine). Double-click in Finder. Check: the first start with Gatekeeper; the Providers group shows path, source, version, login state and route of each CLI; "Send a test notification" (the permission prompt and the notice); a room with one agent of each CLI, one turn each; an approval notice with the window in the back (Claude on Ask, one file write). The owner sends the log lines "a provider is checked" (they hold no personal value) | PRD 13 M4 "done when" part 1; #33; 10 | 2 | **Yes** |
| L4 | The same app, a room whose repository is in `~/Documents`: the folder prompt of macOS, its text, who it names, and that the turn completes after Allow | PRD 5 (f), `docs/drivers.md` #33 "Not tested" | 1 | **Yes** |
| L5 | Optional. The API-key route with a key of the owner: one turn of each CLI with the opt-in on and the subscription login hidden (`CLAUDE_CONFIG_DIR` and `CODEX_HOME` set to empty throwaway folders) | 6.3 (a turn on a key is not tested) | 2 | **Yes**, the owner's key and money. Recommended: skip (decision 1) |
| L6 | Only with decision 2 (a): L3 again with a Developer ID signature and notarization | The hardened runtime, Gatekeeper with a notarized app | 0 extra (with L3) | **Yes** |

Total: L1 to L4 about 9 real turns and 1 compaction step, with the live test 15.2 about 4 to 6: **about 13 to 15 real turns**. L5 adds 2 turns only if the owner wants it. L1 and L2 run in wave 0. L3, L4 and L6 run in wave 5, when the release build exists.

### 15.4 The M4 "done when" (PRD 13, proposed) and how it is proven

| Part | Proof |
| --- | --- |
| The installed app, started from Finder, shows the path, the version, the login status and the route of each CLI | L3 (owner step), with the log lines |
| A default that the user changes in the settings applies to the next new agent | Scenario step 1, and the UI tests of the settings group and the wizard |
| A room exports as Markdown and as JSON | Scenario step 4, live step 3, and one export in L3 |
| Proposed additions (section 17, item 6): an urgent message reaches the running turn of each CLI; an approval raises a notification when the app is in the back | Live step 2; L3 |

## 16. Changes to M1 to M3 contracts

| Earlier contract | Change |
| --- | --- |
| design 2.2 `ProviderDescriptor` | The data fields move to the catalog; `key_variables` is new (5, 6.3) |
| design 2.2 `DriverContext` | `route` (6.3) |
| design 2.2 `DriverEvent`, `DriverError` | `InputsCancelled`, `NotSteerable` (7.2) |
| design 2.2 table "M1 scope of the trait"; design-m3 15 "`steer` stays `Unsupported`" | `steer` is implemented in both drivers; `Capabilities.steer: true` (7.2) |
| design 6 `ProviderService::ready` "only Subscription" (the M1 interim rule) | The route procedure of 6.3. `ReadyProvider` gets `env` and `route` |
| design 4.2 the machine | `steer.rs` hook files; `Urgent`, `UrgentClaimed`, `Steered`; `ClaimUrgent`, `Steer`, `DropHandoffNote` (7.6, 13.1) |
| design-m2 6.6 `list_models` | Returns `ModelList` with `from_fallback` (5.4) |
| design-m2 the hub link | `urgent`, `forget_room` (7.4, 8.3) |
| design-m3 3.2 `AgentDefaults` | `roles` (3.1) |
| design-m3 3.5 `ProviderStatus`, `CapabilityView` | The new fields (3.2) |
| design-m3 6.4 Start fresh order | `DropHandoffNote` first when no row is open; the text gives the order of the code (13.1) |
| design-m3 15 `ready_owed` | One slot for each session row (13.1) |
| design-m3 13.5 the agent form | Texts from `ProviderStatus.texts` (5.5) |
| `logging.rs` "Rotating log files … are not set up yet" | Section 12 |

## 17. PRD changes proposed

Issue 0.3 (wave 0) makes these changes, with the answers of section 18. AGENTS.md and epic #30 change in the same issue.

| # | PRD | Problem | Change |
| --- | --- | --- | --- |
| 1 | 6.3 (last two points), 13 M4 | `providers.json` is "editable" and holds "default arguments". A user-editable argument list can add `--bare`, drop `--strict-mcp-config`, or select plan mode: each is a hard rule of PRD 6.2 and 12. | `providers.json` is a built-in catalog of data (names, login commands, tested versions, fallback models, help texts). The user file in the data directory may set only the fallback model list (decision 4). Flags and route variables stay in driver code. The executable path is the CLI path setting of 5 (b). |
| 2 | 11.8 Providers | The Test button "runs a trivial headless prompt": it spends a turn of the subscription and needs a session with a bus. The no-turn check already gives the login state and the route (5 (d)). | "Check again" runs the no-turn check (decision 3). A Test with a real turn is after v1. |
| 3 | 13 (M1 row and M4 row), 5 (e) | The M1 row moves the API-key fallback to M4; the M4 row does not list it. The automatic fallback of 5 (e) can move agents to a key without notice when the subscription login expires: the risk that D3 names as the reason to strip keys. | Add the API-key route to the M4 row. It needs an opt-in for each provider in the settings, off by default (decision 1). |
| 4 | 7.1 `urgent`, F4, 11.3 | No rule for an urgent message with no recipient (it needs routing), of kind `fyi` (no delivery), in a paused room, or to an agent that waits for an approval or is in a compaction. | Section 7.1, 7.4, 7.8 (decision 8). |
| 5 | 6.1 (`steer`), 7.4 | "A stop returns steered deliveries that did not start to pending": "started" is not defined for Codex, where the steer response only says that the server has the text. F4 "Both drivers support it": a Codex compaction turn does not accept a steer (schema). | Define "started" per driver (7.2). Add the compaction rule. Record that the steer of the current CLI versions is tested by L1 and L2. |
| 6 | 13 M4 "done when" (proposed) | It tests neither steer nor notifications, the two user-visible features of M4 that need a real CLI or a real OS. | Add: "An urgent message reaches the running turn of a Claude agent and of a Codex agent. An approval raises a desktop notification while the app is in the back." |
| 7 | 12 "Data at rest" | "Delete room removes all its rows": no milestone builds it. | M4 builds it for a closed room; the worktrees stay on disk, as for a removed agent (8.7) (decision 7). |
| 8 | 11.8 Providers | The group lacks the CLI path setting of 5 (b), the source of the path, the untested-version warning of 14, and the API-key opt-in. | Add them (section 9). |
| 9 | 11.8 Notifications, 7.5 Quiet room | No default for each kind, no content rule, no rule for a focused window. | Section 10 (decision 6). |
| 10 | 12 Logs | "Rotating log files" with no place and no limit. | `<data dir>/logs/`, 10 MiB a file, 5 files, modes 0700 and 0600 (section 12). |
| 11 | 11.8 Data, 12 | "Export room as Markdown or JSON" with no content rule. The "never export" list of 12 covers only CLI outputs. | Section 8.1 (decision 5): the timeline only; never a token, a hash, an approval input or a transcript. |
| 12 | 2 (state of #33), 5 (f), 14 (Finder risk) | "One owner step stays open on #33"; "Not tested: a double-click in Finder, a Developer ID signature". | After L3, L4 (and L6): record the result and close the step. |
| 13 | 5 "Suggested crates and layout" | The layout lists `worktree.rs` and lacks the M4 modules. | `worktree/`, `catalog/`, `notify/`, `export/`. |
| 14 | 6.3 | "`providers.json` also holds each provider's executable name": the CLI path setting is the user's way to choose the CLI. | The catalog holds the executable name; the user sets a full path in Settings (item 1). |
| 15 | Epic #30 | The epic lists the ACP driver, Gemini CLI, external members, the stdio proxy `agentrooms bus-proxy`, and a "done when" with Gemini. The owner removed each one on 2026-12-03. | Replace the scope with section 1 and the "done when" with PRD 13 M4 (with item 6). |
| 16 | AGENTS.md "Current state" | Says that M3 is in progress. `MACHINE_PROPERTY_CASES` is not named. | M3 is complete (the "done when" passed on 12 December 2026, `docs/drivers.md`). M4 design. The variable and the M4 rules of section 2 and 6.5. |

## 18. Decisions for the owner

Each decision can be answered from this section alone. The design follows each recommendation.

**0. How large is M4?**
- Question: M4 has nine items. Do you want all of them before v1, or a smaller M4?
- Options: (a) all items (18 issues, about 47 % of a weekly budget, section 19). (b) A smaller M4 with no notifications, no delete room, no defaults for role presets and new rooms, no user file for `providers.json`, no separate security review (16 smaller issues, about 40 %). These move to a milestone after v1.
- Recommendation: **(b) if the budget is the limit, else (a).** Each item of (b) that moves has no other item that depends on it. Steer, provider detection, the Finder run, export, the settings groups Providers and Data, the log files and the installer stay, because the PRD or a release blocker needs them.
- Cost: (b) leaves PRD 12 "Delete room" and PRD 11.8 "Notifications" open for v1.

**1. When may an agent use an API key?**
- Question: The app runs agents on your subscription login. When a CLI has no subscription login but your shell has an API key, the PRD says that the app uses the key. That also happens when your login expires, and the key then pays with no warning before it starts.
- Options: (a) The PRD rule: use the key automatically, and show the route "API key". (b) Use the key only when you turn on "Use my API key" for that provider in Settings; off by default. (c) No API-key route in v1: a missing subscription login is always an error.
- Recommendation: **(b).** It keeps the fallback that the PRD wants, and money is never spent on a key that you did not choose in the app.
- Cost: one setting. A turn on a real key is not tested (L5 can test it with your key, for about 2 short turns, if you want).

**2. How is the macOS app signed?**
- Question: macOS blocks a downloaded app that is not signed by a registered developer. A signature with a Developer ID needs a paid Apple Developer account (USD 99 a year) and its secrets in GitHub.
- Options: (a) Developer ID and notarization in the release workflow. (b) An ad-hoc signature: each user opens System Settings, Privacy & Security, "Open Anyway" at the first start. The workflow accepts the Developer ID secrets later with no code change. (c) No release workflow: you build the app on your machine.
- Recommendation: **(b) now; (a) before you share the app with people who are not developers.** No automatic updater in v1: it needs a second signing key that cannot be replaced.
- Cost: (a) USD 99 a year and an Apple account step. (b) a first-start step for each user, and a Developer ID build stays not tested.

**3. What does "Test" in the Providers settings do?**
- Question: The PRD says that the Test button runs a short prompt. That spends a turn of your subscription each time, and needs a full session with the bus.
- Options: (a) "Check again": the no-turn check of the CLI, the version, the flags, the login state and the route. (b) A real turn, as the PRD says.
- Recommendation: **(a).** It shows each fact of the group with no cost. A real turn adds only "the model answers", which the first turn of a room shows.
- Cost: none for (a); (b) is one more issue (M) and a turn for each click.

**4. Can you edit `providers.json`?**
- Question: `providers.json` holds the facts about each CLI. The PRD says that you can edit it, also the default arguments of each CLI. An edited argument can turn off a safety rule (for example the rule that an agent reaches only the bus).
- Options: (a) Built in only; you cannot change it. (b) Built in, and a file in the data folder that can set only the fallback model list of Claude Code. (c) Fully editable, as the PRD says.
- Recommendation: **(b).** The fallback list is the one fact that you may need to change between app releases (when the CLI's own list cannot be read). (c) is refused: it breaks the hard rules of PRD 6.2 and 12.
- Cost: a small reader and its checks (part of an M issue).

**5. What goes into an export?**
- Question: The transcripts of agents hold the tool inputs and outputs, for example the content of files and command output, which can hold secrets.
- Options: (a) The timeline only: room, members, messages, routing decisions, room events. (b) Also the transcripts.
- Recommendation: **(a)** for v1. An export is meant to share or keep the conversation.
- Cost: an export does not show what an agent did inside its turns.

**6. Which notifications, with which text?**
- Question: The app can show a macOS notification when an agent needs approval, stops with an error, hits a guardrail, or when a room becomes quiet.
- Options for the defaults: (a) approval, error and guardrail on, quiet off; (b) all on; (c) all off. Options for the text: (d) only the room name, the agent name and the kind; (e) also the start of the message or the request.
- Recommendation: **(a) and (d)**, and no notification while the app window is in front (the app shows the same facts there).
- Cost: (d) means that you open the app to see what the agent asks.

**7. Delete room in M4?**
- Question: PRD 12 says "Delete room removes all its rows", but no milestone builds it.
- Options: (a) Build it in M4 for a closed room; the git worktrees stay on disk. (b) After v1.
- Recommendation: **(a)**, unless you choose decision 0 (b).
- Cost: part of an M issue.

**8. How does an urgent message behave?**
- Question: An urgent message goes into an agent's running turn. Some cases need a rule.
- Recommendation, as one set: an urgent message must name a recipient (it cannot go to the moderator for routing); not in a paused room; an urgent message to an agent that waits for your approval waits until you answer; during a compaction it waits for the next turn; after Stop turn, an urgent message that the agent did not get yet starts its next turn (PRD 7.4).
- Options: (a) this set; (b) another rule for a case that you name.
- Cost: none.

**9. Change the M4 "done when"?**
- Question: The proposed test of M4 does not test urgent messages or notifications.
- Options: (a) add "An urgent message reaches the running turn of a Claude agent and of a Codex agent; an approval raises a notification while the app is in the back"; (b) keep the PRD text.
- Recommendation: **(a).**
- Cost: the live checks of decision 10 already include these runs.

**10. Approve the real turns and your steps?**
- Question: M4 needs about 13 to 15 real turns on your subscription, and two steps of yours: a double-click start of the downloaded app (L3) and one room in your Documents folder (L4).
- Options: (a) approve as planned (section 15.3); (b) approve L1, L2 and the live test, and do L3 and L4 later before the release; (c) a smaller set that you name.
- Recommendation: **(a).** L3 is the release blocker of #33.
- Cost: the turns, and about 20 minutes of your time for L3 and L4.

## 19. Wave plan

At most 3 issues in a wave. Within a wave no two issues own the same file. `docs/design-m4-issues.md` has the draft of each issue. Sizes: S, M, L. **High risk** issues get the stronger reviewer.

| Wave | Issue | Title | Size | Depends on | Risk | Live / owner |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | 0.1 | M4 contracts: types, catalog skeleton, trait, commands, events, stubs, plugins | L | owner decisions | **high** | no |
| 0 | 0.2 | Live checks L1, L2 (steer) | M | owner approval | | **yes**, 6 turns |
| 0 | 0.3 | PRD, AGENTS.md and epic changes; #293 sort | S | owner decisions | | no |
| 1 | 1.1 | Provider catalog: `providers.json`, overlay, texts, version check | M | 0.1 | | no |
| 1 | 1.2 | Claude driver: steer and the route check | M | 0.1, 0.2 | **high** | no |
| 1 | 1.3 | Codex driver: steer and the route check | M | 0.1, 0.2 | **high** | no |
| 2 | 2.1 | Hub and store: urgent posts and claims, delete room, size limits | M | 0.1 | | no |
| 2 | 2.2 | Provider detection and the API-key route (`cli_env`) | M | 1.1 | **high** (money) | no |
| 2 | 2.3 | Rotating log files | M | 0.1 | | no |
| 3 | 3.1 | Supervisor: steer, #307, #311 | L | 2.1, 1.2, 1.3 | **high** | no |
| 3 | 3.2 | Export and the data commands | M | 2.1 | | no |
| 3 | 3.3 | Notifications | M | 0.1 | | no |
| 4 | 4.1 | UI: the settings groups | L | 2.2, 3.2, 3.3 | | no |
| 4 | 4.2 | UI: Urgent toggle, transcript row, texts from the catalog, room actions, #293 UI items | M | 3.1, 1.1 | | no |
| 4 | 4.3 | Release build, workflow, README install | M | 2.3 | | owner: secrets only with decision 2 (a) |
| 5 | 5.1 | M4 scenario test and property test | M | 3.1, 3.2, 3.3 | | no |
| 5 | 5.2 | Live test of M4 and the Finder runs L3, L4 (closes #33) | M | all | | **yes**, ~6 turns + owner steps |
| 5 | 5.3 | PRD 12 review before the release | S | all | | no |

Dependencies inside a wave: none. 2.2 needs the catalog of 1.1 (the names in its texts). 3.1 needs the driver steer of 1.2 and 1.3 for its FakeDriver parity only; it can start on the fake after 2.1.

File ownership check (each wave): wave 0: 0.1 owns the code, the design file and the new dependencies; 0.2 owns `tests/live_m4_checks.rs`, `docs/drivers.md`, new fixtures; 0.3 owns the PRD and `AGENTS.md`. Wave 1: `catalog/**`, `providers.json`, the fill function of `cli_env/service.rs`; `drivers/claude/**` except `factory.rs`; `drivers/codex/**` except `factory.rs`. Wave 2: `hub/{routing,members,validate}.rs`, `store/hub.rs`, `commands/{rooms,context}.rs`; `cli_env/**`, `drivers/{claude,codex}/factory.rs`, `commands/providers.rs`; `logging.rs`, `logging/**`, `lib.rs` (the logging start only), `state.rs` (the ready line only). Wave 3: `supervisor/machine/{steer,context,session}.rs`, `supervisor/actor/{steer,session}.rs`, `supervisor/turn_input.rs`, `templates/steer_input.txt`, `store/supervisor.rs`, `drivers/fake.rs`; `export/**`, `store/read.rs`, `commands/data.rs`; `notify/**`, `commands/notify.rs`, `lib.rs` (the event sink wrap only). Wave 4: `src/features/{settings,wizard}/**`; `src/features/{composer,transcript,agentForm,roomSettings,approvals}/**`; `.github/workflows/release.yml`, `package.json` (scripts only), `tauri.conf.json` (bundle only), `README.md`, `scripts/release-smoke.mjs`. Wave 5: `tests/m4_scenario.rs`, `tests/hub_property.rs`; `tests/live_m4.rs`, `tests/live_common/**`, `docs/drivers.md`, fixtures; review notes only. No M4 issue after wave 0 edits `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs`, `hub/actor.rs`, `events.rs`, `command_list.rs`, `src/core/**` or `src/state/**`.

Open M4 issues: #231 closes with 2.3. #307 and #311 close with 3.1. #33 closes with 5.2 (L3). #293 closes with 0.3 (its "later" items move to a new issue in the milestone after v1).

**Usage estimate** (the M3 basis: S ≈ 1.2 %, M ≈ 2.3 %, L ≈ 4 % of the weekly usage, with reviews): 3 L, 13 M, 2 S ≈ 44 %, plus the live runs (about 3 %) ≈ **47 %**. With decision 0 (b): issues 3.3 and 5.3 go, parts of 1.1, 2.1 and 3.2 go, and 4.1 becomes M: about **40 %**. This design pass took about 4 %.
