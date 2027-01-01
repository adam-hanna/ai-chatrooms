# Engineering design for M4

This document fixes the contracts that the M4 code is built on (PRD 13, M4 "Breadth"; epic #30). It adds to `docs/design.md` (M1), `docs/design-m2.md` (M2) and `docs/design-m3.md` (M3). The three stay valid. Read the PRD sections that each part names, then the earlier designs, then this document.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (section 19 and `docs/design-m4-issues.md`).
- Where this document changes a rule of an earlier design, section 16 names the rule. Each other rule stays.
- Where this document and the PRD differ, section 17 lists the difference. Issue 0.3 (wave 0) corrects the PRD with the decisions of section 18.
- Section 18 records the decisions of the owner (13 and 14 December 2026). The body of this document follows them. Decision 11 (update notices) was open here: the owner decided it on 28 December 2026 (section 11.4).

The vendor facts come from `docs/drivers.md` (Claude Code 2.1.335 and 2.1.341, codex-cli 0.158.0 and 0.177.4) and from the earlier designs, read on 13 December 2026. Each fact that `docs/drivers.md` does not record has the mark **not tested**, and section 15.3 has a live check for each one that code depends on. The code facts (types, files, functions) were checked against `develop` at commit `0602e10`. A name that does not exist yet has the mark "new".

## 1. Scope

In M4 (PRD 13, epic #30):

| # | Item | PRD | Section |
| --- | --- | --- | --- |
| 1 | `providers.json`: the built-in provider catalog (names, login commands, tested versions, fallback model list, the preset and help texts that the UI shows). A user file only for the Claude fallback model list (decision 4) | 6.3, 11.6, 14 | 5 |
| 2 | Urgent messages (steer) | F4, 6.1, 7.1, 7.4, 11.3; decision 1 of `docs/design-m3.md` | 7 |
| 3 | Export a room as Markdown or JSON, with the full transcripts (decision 5). Delete a closed room (decision 7) | 11.8, 12 | 8 |
| 4 | The other groups of the settings page: Providers, the rest of "Defaults for new agents", "Defaults for new rooms", Notifications, Data | 11.8 | 9 |
| 5 | Provider detection and status: path, how it was found, version, untested-version warning, login state, route, CLI path setting. The API-key route (decision 1) | 5 (b) to (e), 11.8, 13 (M1 row), 14 | 6 |
| 6 | Desktop notifications | 7.5, 11.8 | 10 |
| 7 | The installer and the release build for macOS. The Finder launch of #33 (a release blocker). Linux still builds | 2 (D4, D5), 5 (a), (f), 14 | 11 |
| 8 | Rotating log files (#231) | 12 | 12 |
| 9 | Carried-over bugs: #307, #311. The items of #293 that this section places in M4. Size limits for the texts that go into turn inputs | 8.6, 7.4 | 13 |

Not in M4:

- **Deferred by the owner, after v1** (PRD 1, 5, 6.5): Windows and WSL, Gemini CLI and the ACP driver, external members and their bus tools (`read`, `ack`, `wait_for_messages`), the stdio proxy `aichatrooms bus-proxy`. Epic #30 still lists them: issue 0.3 updates the epic (section 17, item 15).
- **Not asked by the PRD:** a login flow that the app starts (`account/login/start` of Codex is not tested), the Test button with a real turn (decision 3), the fallback with one Claude process for each turn and the bus tool `permission_prompt` (decision 2 of `docs/design-m3.md`).
- **After v1 by decision of the owner:** a Developer ID signature and notarization (decision 2), automatic updates (decision 11; the owner decided it on 28 December 2026: an updater in the app for `v0.2.0`, section 11.4).
- **Moved to M4 by `docs/design-m3.md`, and moved after v1 by this design** (the owner can ask for them again): a change of the moderator in a running room (design-m3 decision 6: it needs a restart of two agents and a hand-over of the routing; the user can close the room and make a new one), and an "Always allow" rule that is wider than one exact input (design-m3 decision 5: a wider rule lets an agent run commands that the user did not see; the exact rule works). PRD 13 does not name either one for M4. The change of the moderator came with M5 (Replace moderator). The wider rule comes in `v0.2.0` (#499, `docs/design-always-allow.md`).
- **The "later" list of #293** (section 13.3).

The owner chose the full M4 (decision 0).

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
    logging.rs                The file layer, attached after the data directory is known (section 12).
    logging/rotate.rs         New. The size-rotating file writer.
    export/                   New. Room export (section 8). Knows no provider.
      mod.rs, markdown.rs, json.rs
    model/
      settings.rs             RoleDefault, ProviderSettings, NotificationSettings (section 3).
      view.rs                 ProviderStatus fields, ProviderTexts, CliSource, DataInfo, ExportFormat,
                              ExportReceipt, ModelOptions, MessageDraft.urgent, CapabilityView.steer.
      enums.rs                TurnEventKind::Steered, CredentialState::OtherCredential (sections 3.3, 6.3).
      events.rs               RoomEventKind::RouteChanged (section 6.3).
    store/
      settings.rs             The new app_meta keys (section 4).
      hub.rs                  claim_urgent_deliveries, delete_room (section 4.2).
      read.rs                 room_export, room_transcript_page (section 4.2).
      supervisor.rs           drop_handoff_note (#311).
    cli_env/                  Route choice, keyed environment, CLI source, version check (section 6).
    drivers/
      mod.rs                  ProviderDescriptor split, DriverContext.route, ModelList, InputsCancelled,
                              NotSteerable (sections 5.4, 7.2).
      claude/, codex/         steer (section 7.3), route check with the chosen route (section 6.4).
      fake.rs                 Steer steps.
    hub/
      routing.rs              Urgent rules of a post (section 7.4).
      members.rs              ClaimUrgent, DeleteRoom (section 7.4, 8.3).
      validate.rs             Size limits (section 13.2).
    supervisor/
      mod.rs, manager.rs      forget_room, release_key_route (sections 6.3, 8.3). Issue 0.1b builds forget_room
                              and the fan-out of release_key_route; issue 1.3 builds the machine part.
      models.rs, sessions.rs  DriverContext from ReadyProvider (section 6.3). Issue 0.1a.
      machine/steer.rs        New hook file: the steer rows (section 7.6).
      actor/steer.rs          New hook file: the steer effects.
      machine/context.rs, machine/session.rs   #307 rows, #311 effect, the key-route release (sections 6.3, 13).
      turn_input.rs           render_steer_input.
    commands/                 New areas: data.rs, notify.rs. Changed: providers.rs, settings.rs, rooms.rs.
  tests/
    m4_scenario.rs            New. The "done when" with FakeProvider (section 15.1).
    live_m4.rs                New. Steer and export with the real CLIs (section 15.2).
    live_m4_checks.rs         New. The live checks L1, L2 (wave 0) and L5 (issue 3.2) (section 15.3).
.github/workflows/release.yml New. The release build of each system (section 11).
src/
  features/settings/          The new groups, one file for each (section 14.3).
  features/composer/          The Urgent toggle.
  features/agentForm/         Texts from ProviderStatus.texts; the role default fill (section 9).
  features/roomSettings/      Delete room, Export with its warning.
  features/timeline/          The RouteChanged line.
```

Module rules that change:

| Module | Change |
| --- | --- |
| `catalog` | Reads `providers.json` as data. Holds no flag that a driver passes, no route variable, and no rule that weakens a safety check. Knows no provider by name. |
| `cli_env` | Chooses the route of each provider (subscription, or API key with the opt-in). Gives each provider its environment. Still knows no provider. |
| `notify`, `export` | Know no provider. Read events and store rows only. |
| `supervisor` | Calls `steer`. Still no provider name: it reads `Capabilities.steer`. A `ProviderId` is data: `release_key_route(provider)` compares IDs only. |
| `hub` | Writes the urgent claim and the delete of a room. It never waits for the supervisor (section 8.3). |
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

/// Decision 6. The defaults are in `impl Default`. Old JSON reads with the
/// default of each missing field (`serde(default)` on the struct).
#[serde(rename_all = "camelCase", default)]
pub struct NotificationSettings {
    pub approval: bool,      // default true
    pub agent_error: bool,   // default true
    pub guardrail: bool,     // default true
    pub quiet: bool,         // default false
    pub api_key_route: bool, // default true: an agent moved to the API-key route (section 6.3)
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

/// New. The answer of the `list_models` command (section 5.4). Replaces the
/// M2 return type `Vec<ModelOption>`; `ModelOption` stays.
pub struct ModelOptions { pub models: Vec<ModelOption>, pub from_fallback: bool }

/// New. The payload of `room://deleted` (section 3.4). It is in `model/`, so
/// that 0.1b changes no type of `model/`.
pub struct RoomDeleted { pub room_id: RoomId }
```

Each type gets the ts-rs derive of AGENTS.md ("Bindings"). `CliSource` replaces no type: `cli_env::FoundBy` stays inside `cli_env` and maps to it.

### 3.3 Enum values (`model/enums.rs`, `model/events.rs`)

```rust
pub enum TurnEventKind { /* M1 to M3 */ Steered }   // text "steered" (section 7.7)

/// `OtherCredential` is new: a credential that the app does not use for an
/// agent (an `apiKeyHelper`, a token variable, a cloud provider, a key in a
/// variable that is not in `key_variables`). Section 6.3.
pub enum CredentialState { Subscription, LoginNeeded, ApiKey, NoCredential, OtherCredential, Unknown }

pub enum RoomEventKind { /* M1 to M3 */
    /// A member started a session on another route than its last session
    /// (section 6.3). The UI shows it; the notifier uses it (section 10).
    RouteChanged { member: MemberId, route: Route },
}
```

`turn_events.type` and `room_events.type` are `TEXT` with no `CHECK`, so the new values need no migration. Each new value gets its binding.

### 3.4 Events (`events.rs`)

| Constant | Name | Payload |
| --- | --- | --- |
| `ROOM_DELETED` (new) | `room://deleted` | `RoomDeleted { room_id: RoomId }` |
| `PROVIDERS_CHANGED` (changed payload) | `providers://changed` | `ProviderStatus[]` with the new fields |

One new room event kind, `RouteChanged` (section 3.3). A steered input is a transcript row (section 7.7), not a room event.

## 4. Store

### 4.1 No migration

M4 needs no migration. The reasons:

- `messages.urgent` exists since M1 (PRD 10). `deliveries.input_id` holds the input of a steer as it holds the input of a prompt.
- `turn_events.type` and `room_events.type` are `TEXT` with no `CHECK`. The new values `steered` (section 7.7) and `route_changed` (section 6.3) need no schema change. No trigger blocks a `DELETE`.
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
    /// The size limit counts only the urgent deliveries (issue 2.1).
    pub async fn claim_urgent_deliveries(&mut self, member: &MemberId, input: &InputId)
        -> StoreResult<Vec<(Delivery, Message)>>;

    /// Deletes each row of a `closed` room in one transaction (section 8.3).
    /// `Conflict` for a room that is not closed (`StoreError` has no
    /// `InvalidState`; the hub checks the state first and answers
    /// `InvalidRoomState`), `NotFound` for an unknown room. Returns the
    /// worktree paths (each non-empty `worktree_path`) and the member IDs
    /// (each member, also a removed one), for the confirmation text and the
    /// scratch folders.
    pub async fn delete_room(&mut self, room: &RoomId) -> StoreResult<DeletedRoom>;
}
pub struct DeletedRoom { pub worktrees: Vec<String>, pub members: Vec<MemberId> }

// store/read.rs
impl Store {
    /// The timeline part (section 8.1) in one read transaction: room,
    /// members (no token hash), messages, routing decisions, room events.
    pub async fn room_export(&self, room: &RoomId) -> StoreResult<RoomExport>;
    /// The transcripts (decision 5), one page at a time, so that a large room
    /// never sits in memory as a whole. Order: member join order, then turn
    /// start time, then turn ID. `after`: the last turn of the page before.
    /// Each page is its own read: a turn that ends during the export can be
    /// in the file as `running`.
    pub async fn room_transcript_page(&self, room: &RoomId, after: Option<&TurnId>, limit: u32)
        -> StoreResult<Vec<TurnExport>>;
}
pub struct RoomExport { /* section 8.1, the timeline parts */ }
/// One turn: member, trigger, state, the stored input (`turns.input`, the
/// copy with no marker), the token counts, the times, and its turn events in
/// `idx` order (each kind, also `permission` and `steered`).
pub struct TurnExport { /* section 8.1 */ }

// store/supervisor.rs (#311, section 13.1)
impl SupervisorStore {
    /// Clears the handoff note that waits for the next start of the member:
    /// the note of its newest ended session row, by the rule of
    /// `start_facts` (no open row, or an open row that is `restarted` and
    /// not ready). Returns true when it cleared one.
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
| `settings.notifications` (new) | `NotificationSettings` | `notify` at each notice |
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

pub enum CatalogError { Parse(String), Invalid(String) }   // Error::Catalog(#[from] CatalogError)

/// The built-in file. A test proves that it parses; at runtime a failure is
/// `Error::Catalog` and the core start fails with that text.
pub fn builtin() -> Result<Catalog, CatalogError>;
/// The built-in file with the user file of section 5.3 applied.
pub fn load(data_dir: &Path) -> Result<Catalog, CatalogError>;
/// One entry of the built-in file. Tests make a factory with it.
pub fn builtin_entry(id: &str) -> Result<ProviderEntry, CatalogError>;
impl Catalog {   // also `Default`: no entry, `OverlayState::Absent`
    pub fn entry(&self, id: &ProviderId) -> Option<&ProviderEntry>;
    pub fn ids(&self) -> impl Iterator<Item = &ProviderId>;
    pub fn from_entries(entries: BTreeMap<ProviderId, ProviderEntry>) -> Self;   // tests
    pub fn with_entry(self, id: ProviderId, entry: ProviderEntry) -> Self;        // tests
}

impl ProviderEntry {
    /// `ProviderStatus.version_tested` (section 6.2). None: an empty text.
    pub fn version_tested(&self, version_text: &str) -> Option<bool>;
}
impl OverlayState {
    /// `ProviderStatus.catalog_note` (section 5.3). Some only for `Ignored`.
    pub fn note(&self) -> Option<String>;
}
/// The first word `N.N.N` of a version text (section 6.2).
pub fn version_number(text: &str) -> Option<&str>;

// catalog/overlay.rs: the reader of section 5.3 (issue 1.1).
pub const USER_FILE: &str = "providers.json";
pub const MAX_USER_FILE_BYTES: u64 = 256 * 1024;
pub(super) fn apply(catalog: &mut Catalog, data_dir: &Path) -> OverlayState;

// cli_env/mod.rs: how `ProviderService` gets the catalog.
pub struct ProviderOptions { /* M1 fields */ pub catalog: Catalog }
impl ProviderOptions { pub fn with_catalog(self, catalog: Catalog) -> Self; }
/// The built-in catalog plus `FakeProvider::entry()` for each provider that it
/// lacks. `ProviderOptions::for_fake_providers` uses it.
pub fn test_catalog(providers: &[ProviderId]) -> Catalog;

// state.rs: the factories of the build, each with its entry.
pub fn app_factories(catalog: &Catalog) -> Result<Vec<Arc<dyn DriverFactory>>, CatalogError>;
```

Rules:

- `serde(deny_unknown_fields)` on each object. A provider ID has only lower-case letters, digits, `-` and `_`. An executable name is one path component with no `/`. Each item of `testedVersions` has the form `N.N.N`. The `displayName` of a provider is not empty. A provider has at most 64 fallback models (`MAX_FALLBACK_MODELS`). Each fallback model has an `id`, no two fallback models of a provider have one `id`, and an absent `displayName` is the `id`; a `displayName` is not empty. The `id` is a plain model name, the rule of the model value of the drivers (`check_model_value` in `drivers/claude/launch.rs`): at most 128 bytes of ASCII letters, digits, `-`, `_`, `.`, `:`, `[` and `]`, with no `-` at the start. So no `id` looks like a flag or holds a space, a control character or a zero-width character, and a model of the list never fails the start of an agent. A text is at most 1,000 characters, has no control character but line feed, and has no zero-width or direction character (U+00AD, U+061C, U+180E, U+200B to U+200F, U+202A to U+202E, U+2060 to U+2064, U+2066 to U+206F, U+FEFF).
- Each factory of the build must have an entry, and each entry must have a factory: a test checks both directions.
- The fallback models are model names in a data file, not in Rust source (AGENTS.md rule). The built-in list holds the aliases that the CLI accepts with `--model` (decision 4): `default` (the one `isDefault` model), `opus`, `fable`, `sonnet` and `haiku`, each with the effort levels `low`, `medium`, `high` and `max` (the `initialize` list of Claude Code 2.1.335, `docs/drivers.md`, "Effort levels"). The display names have no version number, because an alias moves to newer models. The Codex entry has no fallback list (PRD 6.3).
- The Claude driver uses `fallback_models` only when the `initialize` reply has no model list that the parser can read. The factory gives the list to the driver when it makes it. The log says that the fallback list is in use. The agent form shows "The model list of the CLI could not be read. These models come from the app." when `list_models` says so (section 5.4).

### 5.3 The user file (decision 4)

The catalog is built in. The owner chose one exception: a user file for the Claude fallback model list. `<data dir>/providers.json` is optional. The app never writes it and never makes it.

- It may set only `schema` and `fallbackModels` of a provider whose built-in entry has a fallback list (Claude Code only; the Codex entry has none, PRD 6.3). Each other key, an unknown provider ID, a provider with no built-in fallback list, a newer or older `schema` than 1, or bad JSON makes the app ignore the whole file.
- The form: `{ "schema": 1, "providers": { "<provider id>": { "fallbackModels": [ … ] } } }`. `schema` and `providers` are required, and each provider object has exactly the key `fallbackModels`. Each model has the form and the rules of the built-in file (5.2). The user list replaces the built-in list. An empty list is allowed: then the driver has no fallback and fails closed, as in M3. A file that names no provider applies and changes nothing.
- The app also ignores a file that is not a regular file (a folder, a FIFO, a device), a link to nothing, a file that it cannot read, a file that has more than `MAX_USER_FILE_BYTES` (256 KiB), and a file with one key two times in one object (`serde_json::Value` would keep the last value). It follows a link to a regular file. It checks the kind of the path before it opens it, so a FIFO cannot stop the start (a test runs `load` on a FIFO and on a link to a FIFO with a time limit), and it checks the kind of the open file again. Accepted: a FIFO that replaces the file between the check and the open can still make the open wait. That needs write access to the data directory, and a fix needs a platform-specific open with no wait. A bad file never fails `load` and never stops the app.
- An ignored file gives `OverlayState::Ignored(reason)`, a warning in the log (the reason, not the content), and `ProviderStatus.catalog_note` for each provider (`OverlayState::note`: the reason, "the app uses its built-in values", and "restart the app"). The built-in values apply. A reason names no value and no unknown key of the file (a test checks it), only the names of the schema and the display name of a known provider.
- The core reads the file one time, at start. A factory gets its `ProviderEntry` by value when `state::start` makes it, so a later read could not reach it. A change of the file needs a restart of the app; the help of the catalog note says so.
- The rule "a later schema" is: the app reads only the schema versions that it knows. A future app that changes the schema keeps a reader for each older version.

### 5.4 Who reads the catalog

- `state::start` (`state.rs`) loads it, after the data directory is known (a release build learns the directory only there, as for the log file of section 12), and before it makes the factories. It gives each factory its entry: today the factories are `claude::factory::new_factory()` and `codex::factory::new_factory()` with no argument; issue 0.1a gives both a `ProviderEntry` argument (`new_factory(entry)`, new). It gives the catalog to `ProviderService`. A load error fails the start with the text of `Error::Catalog`.
- `ProviderDescriptor` keeps only the code facts (section 7.2). `cli_env` reads `executable_name`, `display_name` and `login_command` from the entry. A provider with no entry is "not found" (a log warning); the catalog test proves that each factory of the build has one.
- `ProviderOptions::login_shell()` has an empty catalog; `state::start` sets the loaded one with `with_catalog`. The factory forms: `claude::factory::new_factory(entry)`, `new_factory_with_limits(entry, limits)`, `codex::factory::new_factory(entry)`, `new_factory_with(entry, options)`. The Claude factory gives `entry.fallback_models` to `ClaudeDriver::new(ctx, limits, fallback_models)`.
- The model list path changes from the driver to the UI. This is a contract change of the M2 trait and command (`docs/design-m2.md`, section 6.6; section 16):

| Layer | Today (M2) | M4 |
| --- | --- | --- |
| `AgentDriver::list_models` (`drivers/mod.rs`) | `DriverResult<Vec<ModelInfo>>` | `DriverResult<ModelList>` (section 7.2) |
| The cache of the supervisor (`supervisor/models.rs`: `ModelsReply`, the task result, the cache entry) and `SupervisorHandle::list_models` (`supervisor/mod.rs`, `manager.rs`) | `Vec<ModelInfo>` | `ModelList` |
| The command `list_models` (`commands/providers.rs`) | `Vec<ModelOption>` | `ModelOptions { models, from_fallback }` (section 3.2) |

Issue 0.1a makes this change in each layer, with `from_fallback: false` from each driver. Issue 2.2 sets it to true in the Claude driver. The UI shows the note when `from_fallback` is true.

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
| Untested version warning (PRD 14) | `version_tested`: the first `N.N.N` token of the version text, compared with `testedVersions` of the catalog (`ProviderEntry::version_tested`). A token is a word of the text with the punctuation at its ends and a leading `v` removed, and each `N` is one or more digits (`1.2.3-beta.1` is not a token). `None`: no CLI, or an empty version text. A text with no token is `Some(false)`. `Some(false)` shows a warning and a log warning; it never blocks. The flag check of `--help` stays the gate (PRD 13). |
| The route (PRD 11.8, 5 (d)) | `ProviderStatus.route`: the route that `ready()` would choose now. The member card and the transcript keep showing `SessionReady.route` of the session (M1). |
| The CLI path setting (PRD 5 (b)) | `choose_cli_path { provider }`: the core opens a file panel (section 6.5), checks that the file is executable, writes `cli.path.<id>`, and refreshes. `clear_cli_path { provider }` removes the key. The override variable still wins. |
| Check again | `list_providers { refresh: true }` (exists). The button reads "Check again". It spends no turn (decision 3). The owner chose no limit on the clicks. Each run is bounded: the probe and each CLI check keep their M1 time limits, and a click while a check runs joins that check (no second run). |
| The API-key route (PRD 5 (e), 13 M1 row) | Section 6.3. |

### 6.3 The route choice

`ProviderDescriptor` gets `key_variables`: the route variables that carry an API key of this provider and that the app keeps on the API-key route.

- Claude Code: `ANTHROPIC_API_KEY` only. `ANTHROPIC_AUTH_TOKEN` (a bearer token, in practice for a gateway, and the app removes `ANTHROPIC_BASE_URL`) and `CLAUDE_CODE_OAUTH_TOKEN` (a login token, not a key with its own bill) are not supported in v1. For both, signal 2 of each turn is `apiKeySource: "none"`, the same value as "no credential", so no turn check can prove the route (`docs/drivers.md`, "Subscription route (#32)", signal 2). Section 17, item 3, records this in the PRD.
- Codex: none. `codex app-server` ignores the key variables (#32), so a Codex key route exists only for a key that `codex login --with-api-key` stored (`account.type: "apiKey"`).

The credential check of each factory (`DriverFactory::credential_state`) gives `ApiKey` only for a key that the app can prove at each turn. Claude Code (`credential_from_status` in `drivers/claude/factory.rs`): `authMethod: "api_key"` with `apiKeySource: "ANTHROPIC_API_KEY"` is `ApiKey`. `api_key` with another source, `api_key_helper`, `oauth_token` and `third_party` become `OtherCredential` (today they are `ApiKey`). Codex: `account.type: "apiKey"` is `ApiKey`.

The procedure of `ready(provider)` and of `refresh`:

1. Check with the stripped environment (as today). `Subscription`: the route is the subscription. The environment is the stripped one. Done.
2. `Unknown`: an error as today. `OtherCredential`: the error `NoSubscription` with the text "<name> uses a credential that the app does not use (an API key helper, a token or a cloud provider). Log in with your subscription." Also with the opt-in on.
3. `ApiKey` from the stripped environment. For a provider with `key_variables` (Claude Code), the stripped environment has no key variable, so the key comes from a settings file of the CLI (`env` in a Claude settings file gives the same `apiKeySource: "ANTHROPIC_API_KEY"`, `docs/drivers.md`, signal 1). The app does not use it: `OtherCredential`, as step 2, also with the opt-in on and also when a subscription login exists. For a provider with no `key_variables` (Codex), it is a stored key: with the opt-in on, the route is the API key with the stripped environment; with the opt-in off, `NoSubscription` as in step 4.
4. Else, when `api_key_fallback` of the provider is off: the M1 errors (`LoginNeeded`, `NoSubscription`). The text names the setting: "<name> has no subscription login. Run `<login command>`, or turn on 'Use my API key' in Settings, Providers." The name and the command come from the catalog, never from a literal in `cli_env`.
5. Else, only when the probe result has at least one variable of `key_variables`: build the keyed environment of the provider (the stripped environment plus each such variable). Check again with it. `ApiKey`: the route is the API key, with the keyed environment. Else, and when the probe result has no key variable: `NoCredential` ("no login and no API key", PRD 5 (e)).

Rules:

- **The supervisor builds each `DriverContext` from `ReadyProvider`.** `ProviderService::ready` returns `ReadyProvider { factory, executable, env, route }` (`env` and `route` are new; `cli_env/mod.rs`). The three places that call `ready` and build a `DriverContext` take `env: ready.env` and `route: ready.route`: the launch of a member (`supervisor/actor/mod.rs`, the `prepare` step of a launch), the model task (`supervisor/models.rs`, `read_models`) and the session list (`supervisor/sessions.rs`, `OpenDriver::new`). They do not call `ProviderService::env()` any more. Thus the model task and the session list get the keyed environment only when the route procedure chose the key for that provider; neither spends a turn. `ProviderService::env()`, the shared stripped environment, stays for the calls that are not a driver: git (`worktree/`), the credential check of step 1, the probe. Issue 0.1a makes this change with `env` = the stripped environment and `route` = `Subscription` (the M3 behaviour). Issue 3.2 adds steps 2 to 5.
- The keyed environment goes only to the drivers of that provider. The shared `AgentEnv` stays stripped. `Debug` of `ReadyProvider` and of `AgentEnv` shows no name and no value of a variable (a count).
- `DriverContext.route` is the route of step 1, 3 or 5. The positive route check of each driver (PRD 5 (d), section 6.4) fails the start when the CLI reports another route (`StartCheck::Route`), and fails each turn whose signal does not match the route.
- **The route of a session ends with the consent** (P0 of both reviews of PR #312). A Claude process keeps the key in its environment for its whole life, and a launch in flight can still bring a key route. So the rule is stated by the **driver**, not by the last known route.
  - **The command.** When the user turns `api_key_fallback` of a provider off, `set_api_key_fallback` (issue #357; or `set_provider_settings`) writes the setting, then calls `SupervisorHandle::release_key_route(provider)` and waits for it, then refreshes the statuses and returns them. The guarantee to the user: **no turn, no compaction, no handoff turn and no apply step starts on the key after the command returned.** A turn or a step that started before it ends as normal (it was already paid).
  - **The fan-out.** `release_key_route(provider)` sends `MemberCommand::ReleaseKeyRoute { provider, reply }` to each actor. The manager does not wait in its loop: it keeps one waiter for the call, counts the answers (an actor that ends counts as an answer, from `on_task_end`), and answers the caller when each actor answered. The time limit is `Limits::start` of the supervisor. At the limit the call returns `SupervisorError::Timeout(usize)` (new: the count of actors that did not answer); the command then returns the error (kind `unavailable`) "The settings are saved. <n> agents did not confirm in time that they stopped using the API key of <providers> ('Use my API key' is off for <providers>). Each one drops its key process when it reads the command." (the text of "As built by issue 3.2" below). Each command stays in the inbox of its actor, so the flag still comes; only the guarantee above is not proven for those agents. An actor reads its inbox between steps, so a miss means an actor that is stuck in one step: a bug, and the log names the member.
  - **The flag.** An actor whose member has another provider answers at once and does nothing. Else the machine sets `release_owed` (in `SessionPart`, `machine/session.rs`) when **a driver exists or a launch is in flight** (`Call::Launch`), **unless the route of that driver is known and is `Subscription`** (the `SessionReady` of the current driver came with `route: Subscription`; `Launch.ready` during a launch). With no driver and no launch it does nothing: the next start runs `ready()`. The actor answers after the step that set the flag.
  - **When the driver goes.** With `release_owed`, the machine gives `DropDriver` **at the first moment when no turn and no step runs, in each state** (`idle`, `held`, `error`, `needs_approval` after a stopped turn, "steer held", a launch that just ended), **before each other effect of that step that starts work** (a claim, `PromptFirstTurn`, a compaction, a handoff turn, an apply, a steer). The cases:
    - `SessionReady { route: ApiKey }` of a launch in flight: `DropDriver` at once, before the first turn and before `PromptFirstTurn`. `SessionReady { route: Subscription }`: clear `release_owed` (the new driver is not on the key).
    - The `TurnCompleted` of a turn: the M1 effects of the ended turn, then `DropDriver` in the same step, before the claim and before a queued context step.
    - The `TurnCompleted` of a turn with a held steer (7.6, row 15): `DropDriver` at once; no "steer held". The held input goes back to `pending` with no attempt (`FinishInputs(Retry { count_attempt: false })` before `DropDriver`), and the next turn takes it on the new driver.
    - A compaction, handoff or apply step that runs: it ends as normal; `DropDriver` comes at its end, before the next effect.
    - A `Claimed` batch that arrives after the flag: back to `pending` with no attempt, and `DropDriver`.
    - `Urgent` with `release_owed`: `want = true`; no steer goes out ("can steer" is false, 7.6).
    - A turn that the CLI starts by itself (#195) needs a live driver with no turn; at that moment the driver is already gone.
  - After `DropDriver` the flag clears. The same step launches the same session again with a new `ready()` (`SetStatus(starting)`, `DropDriver`, `Resume`, or `Start` for a new session that never ran a turn): after a `DropDriver` the machine starts no driver by itself (issue 1.3, section 16). With the opt-in off, `ready()` gives the M1 error (login needed or no subscription), and the member shows it. On Claude Code `DropDriver` ends the process of the member. On Codex it ends the thread of the member in the shared process, and the resume runs `account/read` again.
  - **Where it is built.** The glue (issue 0.1b) calls `session::release_gate(machine, out)` at the start of `advance` (`machine/mod.rs`), in `try_ready` when a launch is complete (before the first turn and before `idle`), and in the `Claimed` arm; when it gives `DropDriver`, the caller gives no other effect in that step. Each driver sends `SessionReady` before `start` or `resume` returns, so at `SessionReady` the launch call is still pending: the launch is complete only in `try_ready`, in each order of the two inputs. Issue 1.3 fills the hook. The machine tests of 1.3 cover each case above, also a launch in flight; scenario step 7 (15.1) covers a launch in flight and a claim in flight.
  - **The login comes back.** At each `refresh` (the "Check again" button, the start of the app), when step 1 gives `Subscription` for a provider, the command `list_providers` also calls `release_key_route(provider)`. The members of that provider move back to the subscription by the same path. The Providers group tells the user to click "Check again" after a new login. **Not tested** (L5.4, an optional owner step of 15.3): whether a running `codex app-server` reads a changed login (`codex login` while it runs) by itself. **The app does not depend on it: the app's own check decides.** Each launch of a member (a start, a Retry, a restart) calls `ProviderService::ready` before `factory.create` (`supervisor/actor/mod.rs`), and "Check again" runs the same check. The Codex factory gives a new driver a new process when the route changed, and when the running process reported a login problem (a login error or a refused key in a turn, or an `account/read` that does not match the route of the check: `AppServer::login_stale`). The new process reads the current login at its start. See "As built" below.
- **A notice when a member moves to the key.** `Machine.route` comes from the member status (`MemberStatus.route`) at the actor start, through a new field `MachineSetup.last_route` (issue 0.1b; today it is `None` at each start, `Machine::with_setup`). At a `SessionReady` whose route differs from `Machine.route`, the machine adds `RoomEvent(RouteChanged { member, route })`, with one exception: `None` to `Subscription` gives no event (a new member on the subscription). So the first `SessionReady` of a member on `ApiKey` gives it, and a restart of the app does not give it again: with the event, the machine gives a `SetStatus` with the new route in the same step, after the event, so the stored `MemberStatus.route` has it also during the first turn and after the gate dropped the driver in `try_ready` (review of PR #341, P1-2). A stop of the core between the two effects gives a second event, not a lost one. The recovery at the start of the app (`recover` in `store/hub.rs`) resets the status of each agent, and keeps its stored route. The other writes of a status that are not from the machine also keep it (issue #347): the Reopen of a room, the cleanup after an actor panic, and the writes of an actor that cannot read its member row. Before this, a Close and a Reopen gave the event again. `None` to `Subscription` gives no event and no `SetStatus` of its own: a stored `None` also gives no event for `Subscription`. A release during a launch that comes on the key gives `RouteChanged(ApiKey)`, then the gate drops that driver, and the next launch gives `RouteChanged(Subscription)`: two rows in the timeline (and a notice) for a key driver that ran no turn and paid nothing. Issue 1.3 keeps this behaviour; the owner may change it (for example: the event only when the launch is complete and the gate did not drop it). `sessions.route` is the route at the open of the session row. A later launch of the same session on another route (the new launch of the gate, an expired login) does not change it. The current route is `MemberStatus.route` and the `RouteChanged` events; no reader may take `sessions.route` as the current route (for example the export of issue 4.1). The timeline shows "<agent> now uses your API key" or "<agent> uses your subscription again". The notifier sends a notice for a change to `ApiKey` (section 10).
- The core reads the environment one time, in the login-shell probe at start. A key that the user exports later needs a restart of the app. The value of a key stays in the memory of the core while the app runs. It is never logged, never stored and never shown.
- Login needed is a separate state (PRD 5 (e)). With the opt-in on, a login that expired makes the next start use the key, also an automatic restart. The `RouteChanged` event and its notice tell the user. The Providers group shows "Route: API key (your subscription login is not found)".

**The route of each turn (signal 2 of #32).** The start check proves the route before the first turn. A Claude settings file can change the route of a later turn, so the Claude driver checks each turn (M1 does this for the subscription):

| Driver | `Subscription` | `ApiKey` |
| --- | --- | --- |
| Claude (`system/init` of each turn) | `apiKeySource: "none"` and `served_by_anthropic: true` (M1) | `apiKeySource: "ANTHROPIC_API_KEY"` and `served_by_anthropic: true` |
| Codex | the M1 check of each start and resume (`account/read`). The driver reads no route signal in a turn. | the same check with `account.type: "apiKey"` |

A turn whose signal does not match fails as an M1 route failure of a turn.

**Tested live by L5** (15 December 2026, `docs/drivers.md`, "L5: the API-key route (#325)"): a paid turn on the key completed on both CLIs, with the signals of the table above (Claude Code signal 2: `apiKeySource: "ANTHROPIC_API_KEY"`, `served_by_anthropic: true`; Codex: `account.type: "apiKey"`, `modelProvider: "openai"`). The rule of this section stays. A paid turn on the key gave no `rate_limit_event` and no `account/rateLimits/updated`; the app does not need them (As built, below). The no-credit texts of both CLIs are tested live (#371). **Not tested:** a refused key (HTTP 401) live, and L5.4 (an optional owner step; the app does not depend on it).

**As built by issue 3.2 (#325).** The details that the text above leaves open:

- `ProviderError::LoginNeeded { provider, name, login_command }` and `ProviderError::NoSubscription { provider, name, login_command, credential }` (`cli_env/mod.rs`). `name` and `login_command` come from the catalog. The texts: step 4 and a stored key with the opt-in off: "<name> has no subscription login. Run `<login command>`, or turn on 'Use my API key' in Settings, Providers."; `OtherCredential`: the text of step 2; `NoCredential` (step 5): "<name> has no login and no API key. Run `<login command>`. A key that you export in your shell needs a restart of the app."; `Unknown`: "The app cannot read the login state of <name>. …". With the opt-in off, `LoginNeeded` and `NoCredential` of step 1 both give `LoginNeeded`.
- Step 5, the keyed check: `ApiKey` is the route; `OtherCredential` stays `OtherCredential`; `LoginNeeded` and `NoCredential` give `NoCredential`; `Subscription` and `Unknown` give `Unknown` (no driver can prove that route).
- `ready` reads `api_key_fallback` at the call, and again after the checks when it chose `ApiKey`: an opt-in that went off during the checks (seconds) refuses the key.
- `ProviderStatus`: `credential` is the result of step 1, and a key of a Claude settings file (step 3) shows as `OtherCredential`. `route` is the route that `ready` would choose now (`None` with a missing flag or an error). `usable` is: installed, no missing flag, and a route (M1 to M3: the subscription only), so a provider on the allowed key is usable. `api_key_fallback` is the setting. `source` comes from `FoundBy`. The INFO line "a provider is checked" has `source`, `route` and `api_key_fallback`, and no path.
- `set_provider_settings` releases each provider that is off in the new settings, also when it was off before (the review of PR #349). Thus a retry after `Timeout(n)`, or a second "off" while the first one waits, answers only after a release. A release does nothing to a member with no driver or with a driver on the subscription. The releases run at the same time. The command refreshes with `ProviderService::refresh_now`, then answers. Each release goes to each actor, so one stuck actor is late in each release: `Timeout(n)` gives the largest count, and with more than one late release the text says "At least <n> agents …". The text of the error (kind `unavailable`) replaces the one of "The fan-out" above, because one save can turn a provider on and release another one that is off (the review of PR #354): "The settings are saved. <n> agents did not confirm in time that they stopped using the API key of <providers> ('Use my API key' is off for <providers>). Each one drops its key process when it reads the command." It names only the providers whose release was late. The settings stay saved.
- A `ConfiguredPathMissing` status has `source`: `override` when the override variable (or the test option `cli_paths`) named the missing file, `setting` when `cli.path.<id>` named it (the review of PR #354). A CLI that is not found with no configured path has no `source`. `list_providers { refresh: true }` releases each provider whose step 1 gives `Subscription`; a `Timeout` there is logged, and the command still answers with the statuses.
- "Check again": `ProviderService::refresh` joins a refresh that runs (one lock and a count of refreshes); `refresh_now` (the setting commands, `choose_cli_path`, `clear_cli_path`) never joins one that started before it. A joined refresh started before the click: a click directly after a new login, while the first refresh of the start still runs, gets the result of the old login. A second click gets the new one.
- **A refused key or no credit (#371, found by L5 on 15 December 2026).** On the API-key route, the driver gives `ErrorKind::ApiKeyRefused` with its own text, and the member stops with `MemberErrorKind::ApiKeyRefused`: its messages wait, and Retry tries again after the user acts. It is not `RateLimited` (no hold and no automatic retry) and not `Other`. The Claude text says that a wait does not help ("Credit balance is too low"). The Codex text does not say it: the CLI does not show the HTTP status, so a quota that a wait ends is not excluded (review of PR #349); a `RateLimited` error on the key route is not tested. The text says what the CLI output shows: "the API accepted your API key, but its account has no credit" (Claude Code: "Credit balance is too low", HTTP 400 `billing_error`; Codex: `usageLimitExceeded` "Quota exceeded …"), or "the API refused your API key (HTTP 401)". It never holds a part of the key: the Codex 401 text can hold a masked key, so the text is the app's own. On the subscription route the M2 classification stays (a Codex `usageLimitExceeded` is the plan limit). The Codex member keeps the route of its driver for each new thread (`Member::set_key_route` in `drivers/codex/server.rs`): each start and resume makes a new `ThreadParser`, and before the final review of PR #349 that parser lost the route, so the classification did not run through the real driver. `after_a_login_error_the_next_start_gets_a_new_process` (`tests/codex_driver.rs`) and `a_turn_on_the_key_with_no_credit_gives_api_key_refused` (`tests/claude_driver.rs`) test it through the drivers. `hub/` and `supervisor/` see only the kind and the text. The notification "<agent> stopped with an error" (section 10) now comes for this case; it names no cause, as for each agent error.
- A stored Codex key with the opt-in off (`NoSubscription { credential: ApiKey }`) maps to `MemberErrorKind::LoginNeeded`: it has the text of step 4 and the same remedy (L5.3 showed it as `Other`).
- A failed login-shell probe: the base environment is the environment of the app (`base_environment`, PRD 5). The key of step 5 then comes from the environment of the app, not from the login shell. `probe_failed` in the status shows it.
- Codex (`drivers/codex/factory.rs`): one shared process serves one route. A `create` with another route than the running process starts a new process for the new route; the old one serves its drivers until the last one goes. This is the restart of "The login comes back", built whatever L5 shows.
- **The rule while L5.4 is not tested** (the third L5 run): the app does not depend on whether a running `codex app-server` reads a changed login by itself. The factory also gives a new driver a new process when the running process reported a login problem: a `LoginNeeded` or `ApiKeyRefused` event of any member of the process (`Member::deliver` in `drivers/codex/server.rs`), or an `account/read` at a start that does not match the route of `ready` (`check_route` in `drivers/codex/driver.rs`). The flag is `AppServer::login_stale`. So a Retry after a new login, or after a new key, always reaches a process that read the current login at its start. Test: `after_a_login_error_the_next_start_gets_a_new_process` (`tests/codex_driver.rs`).
- **Open item: a key stored while members run.** One case still depends on L5.4. If a running `codex app-server` reads a changed login by itself, a `codex login --with-api-key` while members run on the subscription with the opt-in OFF would bill the key with no check until the next start of each member: Codex reads no route signal in a turn. A route check before each turn (`account/read` with `refreshToken: false` before `turn/start`) closes it whatever L5.4 shows. It is not built: it changes the table "The route of each turn" above, and the owner decides it. `docs/drivers.md`, "L5: the API-key route (#325)", gives the observation of L5.4.
- **Cost, usage and limits on the key route** (L5, run 3). The context display uses the `Usage` event (Claude Code: the `usage` of the `result`; Codex: `thread/tokenUsage/updated`); both come on the key route. The rate-limit signals give only the reset time of a `RateLimited` error (#217). A paid turn on the key gave no `rate_limit_event` and no `account/rateLimits/updated`. With no signal, a `RateLimited` error has no reset time, and the supervisor holds the member for the backoff (`rate_limit_backoff`). The reset time of Codex is in the state of one shared process, and each route has its own process, so a reset time of the subscription never reaches a member on the key. The app reads no cost field and shows no cost.
- `choose_cli_path` takes an `AppHandle` and opens the panel of `tauri-plugin-dialog` off the async threads. Its body `choose_cli_path_with(core, provider, panel)` takes the panel as a closure, so that a test gives a stand-in. An unknown provider is `not_found` and opens no panel; a file that is not an absolute path to an executable regular file is `invalid`. One panel at a time: a second call while a panel is open is `invalid` ("A file panel is already open.") and opens no panel. The override variable (`AICHATROOMS_CLI_<EXECUTABLE NAME IN UPPER CASE>`) still wins over the chosen file: the command writes the setting and returns the path, and the status shows `source: override`. The settings page (section 9) must show that case. The store gets two glue methods for the plain-text key `cli.path.<id>`: `Store::set_setting_text` and `Store::remove_setting` (`store/settings.rs`).

**As built by issue 3.2 (#325).** The details that the text above leaves open:

- `ProviderError::LoginNeeded { provider, name, login_command }` and `ProviderError::NoSubscription { provider, name, login_command, credential }` (`cli_env/mod.rs`). `name` and `login_command` come from the catalog. The texts: step 4 and a stored key with the opt-in off: "<name> has no subscription login. Run `<login command>`, or turn on 'Use my API key' in Settings, Providers."; `OtherCredential`: the text of step 2; `NoCredential` (step 5): "<name> has no login and no API key. Run `<login command>`. A key that you export in your shell needs a restart of the app."; `Unknown`: "The app cannot read the login state of <name>. …". With the opt-in off, `LoginNeeded` and `NoCredential` of step 1 both give `LoginNeeded`.
- Step 5, the keyed check: `ApiKey` is the route; `OtherCredential` stays `OtherCredential`; `LoginNeeded` and `NoCredential` give `NoCredential`; `Subscription` and `Unknown` give `Unknown` (no driver can prove that route).
- `ready` reads `api_key_fallback` at the call, and again after the checks when it chose `ApiKey`: an opt-in that went off during the checks (seconds) refuses the key.
- `ProviderStatus`: `credential` is the result of step 1, and a key of a Claude settings file (step 3) shows as `OtherCredential`. `route` is the route that `ready` would choose now (`None` with a missing flag or an error). `usable` is: installed, no missing flag, and a route (M1 to M3: the subscription only), so a provider on the allowed key is usable. `api_key_fallback` is the setting. `source` comes from `FoundBy`. The INFO line "a provider is checked" has `source`, `route` and `api_key_fallback`, and no path.
- `set_provider_settings` releases each provider that is off in the new settings, also when it was off before (the review of PR #349). Thus a retry after `Timeout(n)`, or a second "off" while the first one waits, answers only after a release. A release does nothing to a member with no driver or with a driver on the subscription. The releases run at the same time. The command refreshes with `ProviderService::refresh_now`, then answers. Each release goes to each actor, so one stuck actor is late in each release: `Timeout(n)` gives the largest count, and with more than one late release the text says "At least <n> agents …". The text of the error (kind `unavailable`) replaces the one of "The fan-out" above, because one save can turn a provider on and release another one that is off (the review of PR #354): "The settings are saved. <n> agents did not confirm in time that they stopped using the API key of <providers> ('Use my API key' is off for <providers>). Each one drops its key process when it reads the command." It names only the providers whose release was late. The settings stay saved.
- **One change at a time (issue #357).** Two commands write the provider settings: `set_api_key_fallback { provider, on }` (the toggle of the settings page) and `set_provider_settings { settings }` (the full map). Both run one helper, `write_release_refresh` in `commands/providers.rs`: write, then release, then refresh. Each one holds `ProviderService::lock_settings` (a `SettingsLock`, the only writer of the provider settings in the commands) from its read of the stored value to the end of its refresh. The rules:
  - `set_api_key_fallback`: an unknown provider is `not_found`, and nothing is read or written. Under the lock: read the stored settings, change the entry of `provider` only, write, release `provider` when `on` is false (also when it was off before, as above), refresh, answer the statuses. A failed read fails the command (the store error) and writes nothing: a write built on a failed read could lose the values of the other providers. A stored value that does not parse is not a failed read: the store gives the default (each opt-in off), as `ready` reads it, and the command writes a new map with only its own entry. The entries of the other providers are the stored ones at the time of the write, so two changes of two providers never lose a value.
  - `set_provider_settings` never turns an opt-in on. A map with `true` for a provider whose stored value is not `true` (off, no entry, or an unknown provider) is refused with `invalid` ("The settings are not saved: 'Use my API key' is off for <names> in the saved settings. Only the toggle of one provider turns it on (set_api_key_fallback).") and writes nothing. A `true` equal to the stored value, `false` and a missing entry are allowed: turning off stays possible through both commands. The map replaces the stored one, so a provider that the map does not name goes off (and is released). The command reads the stored value only when the map has a `true`; a failed read then fails the command and writes nothing. A map with no `true` needs no read, so the user can turn each key off also when the store cannot read the old value (the write replaces it). Thus only an explicit action of the user for one provider turns its key on, and a stale map of any caller cannot.
  - What the lock covers: the read, the write, the release and the refresh. The answer of each command (the statuses, the timeout text) thus shows its own change, and no other change comes between its write and its answer. A second command waits for the first, at most the time limit of the releases (`Limits::start`) plus one refresh. It is not refused: the UI already sends one change at a time (issue 5.1), and another caller gets the order of the calls. The supervisor never takes the lock: `ready` reads the settings from the store with no lock (at its call, and again after the checks, as above), and `release_key_route` waits only for the actors. So a launch during a long release is never blocked, and no wait cycle with the supervisor exists. `list_providers { refresh: true }`, `choose_cli_path` and `clear_cli_path` do not write the provider settings and do not take the lock.
  - The UI (`src/state/controller.ts`) sends `set_api_key_fallback` with the provider and the new value, and no map. It keeps the rule of one change at a time, the result texts and the read of the settings after each change (also after an error).
- A `ConfiguredPathMissing` status has `source`: `override` when the override variable (or the test option `cli_paths`) named the missing file, `setting` when `cli.path.<id>` named it (the review of PR #354). A CLI that is not found with no configured path has no `source`. `list_providers { refresh: true }` releases each provider whose step 1 gives `Subscription`; a `Timeout` there is logged, and the command still answers with the statuses.
- "Check again": `ProviderService::refresh` joins a refresh that runs (one lock and a count of refreshes); `refresh_now` (the setting commands, `choose_cli_path`, `clear_cli_path`) never joins one that started before it. A joined refresh started before the click: a click directly after a new login, while the first refresh of the start still runs, gets the result of the old login. A second click gets the new one.
- A failed login-shell probe: the base environment is the environment of the app (`base_environment`, PRD 5). The key of step 5 then comes from the environment of the app, not from the login shell. `probe_failed` in the status shows it.
- Codex (`drivers/codex/factory.rs`): one shared process serves one route. A `create` with another route than the running process starts a new process for the new route; the old one serves its drivers until the last one goes. This is the restart of "The login comes back", built whatever L5 shows. L5.4 records whether a running `codex app-server` reads a new login by itself.
- **Open item that L5.4 decides.** If a running `codex app-server` reads a changed login by itself, a `codex login --with-api-key` while members run on the subscription with the opt-in OFF would bill a key with no check until the next start. Then the Codex driver must react to the account change (`account/updated`) by a route check or a stop. `docs/drivers.md`, "L5: the API-key route (#325)", gives the observation that decides it.
- `choose_cli_path` takes an `AppHandle` and opens the panel of `tauri-plugin-dialog` off the async threads. Its body `choose_cli_path_with(core, provider, panel)` takes the panel as a closure, so that a test gives a stand-in. An unknown provider is `not_found` and opens no panel; a file that is not an absolute path to an executable regular file is `invalid`. One panel at a time: a second call while a panel is open is `invalid` ("A file panel is already open.") and opens no panel. The override variable (`AICHATROOMS_CLI_<EXECUTABLE NAME IN UPPER CASE>`) still wins over the chosen file: the command writes the setting and returns the path, and the status shows `source: override`. The settings page (section 9) must show that case. The store gets two glue methods for the plain-text key `cli.path.<id>`: `Store::set_setting_text` and `Store::remove_setting` (`store/settings.rs`).

### 6.4 Driver changes for the route

- Claude, the start check (the `account` object of the `initialize` reply, `route_from_account` in `drivers/claude/parser.rs`):
  - On `Route::Subscription`: the M1 rule, unchanged (`subscriptionType` present, `apiProvider: "firstParty"`, no `apiKeySource`, no `tokenSource`).
  - On `Route::ApiKey`: accept only `apiProvider: "firstParty"` and `apiKeySource: "ANTHROPIC_API_KEY"` (a variable of `key_variables`). Refuse each other `apiKeySource` (also `apiKeyHelper`), a `tokenSource` with no `apiKeySource` (also `tokenSource: "none"`, "no credential"), and each other `apiProvider`. A `tokenSource` next to the key source is allowed: the CLI showed `tokenSource: "claude.ai"` with a key and a stored login. Then send `SessionReady { route: ApiKey }`.
  - The per-turn check: today the parser computes `route_signal_ok` for the subscription only (`parser.rs`, `InitInfo`). The parser gives `api_key_source` and `served_by_anthropic` in `InitInfo` instead, and `driver.rs` compares them with `DriverContext.route` (the table of 6.3).
- Codex: on `Route::ApiKey` the start check accepts `account.type: "apiKey"` and nothing else. Today it refuses `Route::ApiKey` (`drivers/codex/driver.rs`).
- Each driver still sends the full launch settings, and still removes nothing else.

### 6.5 File panels

The webview never sends a path that the core writes or runs (section 2). For `choose_cli_path` and `export_room` the core opens the panel with the Rust side of `tauri-plugin-dialog`, off the main thread (`spawn_blocking`). The webview gets no dialog permission: `capabilities/main.json` does not change. A cancel returns `null`.

The UI must not use `window.alert`, `window.confirm` or `window.Notification`. The init scripts of the dialog and notification plugins replace them, and with no permission they do not work: `confirm` returns a promise, which is always truthy. A question to the user is a component of the UI. The notification script logs one refused call in the console at each page load; this is accepted. Issue 0.1b adds a frontend test that forbids the three names in `src/`.

## 7. Urgent messages: steer (PRD F4, 6.1, 7.1, 7.4, 11.3; decision 8)

### 7.1 What the user gets

- The composer has an Urgent toggle. It is enabled only when the message names at least one recipient, the kind is not `fyi`, and the room is running (decision 8).
- An urgent message to an agent with a running turn reaches that agent inside the turn, when the tool call or the model request in progress ends (PRD F4). It does not stop the work. To stop the work at once, the user clicks Stop turn and then posts.
- An urgent message to an idle agent is a normal delivery: the next turn starts with it.
- An urgent message to an agent in a turn that its CLI started by itself (#195), or in a compaction, handoff or apply step, waits: the next turn of the agent starts with it (decision 8).
- While a permission request of the agent waits, the urgent message waits for the answer. Then it is steered into the turn if the turn still runs, or the next turn starts with it (7.6, row 4 and `after_step`; 7.8). Issue #316 corrected this line to agree with 7.6 (review of PR #335).
- An urgent message to `@all` goes to each agent of the room, as each message to `@all` (PRD 7.2). Each agent gets it by the rules above.
- The timeline shows the Urgent badge (exists). The transcript of the agent shows the steered input in the turn that took it (section 7.7).
- The help of the toggle (issue 4.3, owner decision: the text must be true for each CLI; Codex takes the message at once, and Stop turn almost never cancels it; Claude Code takes it at the next tool boundary or runs it as the next turn): "A working agent gets an urgent message during its current turn, when its CLI can take it, or else in its next turn. An urgent message does not stop the work. To stop the work, use Stop turn before you send." The catalog has no such text, so the text is `URGENT_HELP` of `Composer.tsx`. While the toggle is disabled, its help says why: "An urgent message needs a running room.", "An FYI cannot be urgent. Select another kind.", or "An urgent message needs a recipient. Name an agent with @, or use @all." The toggle keeps the choice of the user while it is disabled, but a send carries `urgent` only while it is enabled; a send with no error turns it off. A refusal of the hub (7.4) shows as each error of a send.

### 7.2 Driver contract (`drivers/mod.rs`)

```rust
pub trait AgentDriver {
    /* M1 to M3 methods; one return type changes (section 5.4): */
    async fn list_models(&mut self) -> DriverResult<ModelList>;
}

/// New. `from_fallback`: the models come from the catalog, because the CLI
/// list could not be read (section 5.2). Only the Claude driver sets it.
pub struct ModelList { pub models: Vec<ModelInfo>, pub from_fallback: bool }

pub enum DriverEvent {
    /* M1 to M3 values */
    /// Steered inputs that the CLI dropped or refused before they started
    /// (the "started" rule below): the inputs in the `cancelled` list of the
    /// reply to the interrupt with `cancel_queued` (Claude; never an input
    /// that a `result` lists in `user_message_uuids`), an error result of
    /// `turn/steer`, or a steer with no `userMessage` item before the
    /// `turn/completed` of its turn (Codex, section 7.3). The supervisor
    /// returns them to `pending` with no attempt.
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

pub struct DriverContext { /* M1 fields */ pub route: Route }   // section 6.3; env comes from ReadyProvider
```

Rules of `steer(input)`:

- The supervisor calls it only while a delivery turn of the member runs: after `TurnStarted` and before its `TurnCompleted`. Never in a turn that the CLI started by itself (#195: a steer there is not tested, and L1 leaves it out), a compaction step, a handoff step, an apply step, a first turn, or while a permission request of the member is open. A later change can allow the turn of the CLI after a live check.
- It returns after the write, with no wait for a reply of the CLI, as `interrupt` does (design-m3 5.1), so a dropped call cannot leave the input in an unknown state. It returns `NotSteerable` when the driver knows before the write that no turn can take it (no running turn, a step of the driver, a turn that is ending), and `Unsupported` when `capabilities().steer` is false. A refusal that comes later from the CLI (a Codex error result of `turn/steer`) is an `InputsCancelled` for that input.
- Each input that `steer` accepted ends exactly one time: in the `inputs` of a `TurnCompleted` (the running turn, or on Claude Code the next turn), in an `InputsCancelled`, or with `Exited`.
- A steered input "starts" when the CLI gives it to the model: Claude `command_lifecycle` `started` (or the `uuid` in `user_message_uuids` of a `result`; a later `cancelled` line does not undo the start, #315); Codex, the `userMessage` item of the input in the turn (its `clientId` is the input ID). For Codex this means that the thread holds the text: on codex-cli 0.177.4 the item comes milliseconds after the accept, and the model probably gets the text within about 1 s (#315, `docs/drivers.md`, "M4 live checks"). This is the "started" of PRD 7.4 (section 17, item 5).
- `interrupt` cancels each steered input that did not start (PRD 6.1, AGENTS.md). The driver reports them with `InputsCancelled` before the `TurnCompleted` of the stopped turn. One exception (Claude, issue 2.2): when the interrupt reply or the `cancelled` line of a waiting steer comes after the `result` of the stopped turn, the `InputsCancelled` comes after that `TurnCompleted`. No recording shows this order. The input still ends one time; the machine takes row 15, then row 17 (7.6).
- `Capabilities.steer` becomes `true` for both real drivers. `CapabilityView.steer` carries it to the UI.

### 7.3 What each CLI does

| Fact | Claude Code | Codex | Source |
| --- | --- | --- | --- |
| The mechanism | A further user message line with a `uuid`, while a turn runs. No `priority` member. | `turn/steer {threadId, expectedTurnId, input, clientUserMessageId}` (`clientUserMessageId` = the input ID; accepted with no `experimentalApi`). Never a second `turn/start`. | #5, #10: tested on 2.1.335 and 0.158.0; #315: tested on 2.1.341 and 0.177.4 |
| When the model gets it | At the next tool boundary of the running turn. A running tool is not stopped. | 0.158.0: when the model request or the tool call in progress ends, in the same turn. 0.177.4: the `userMessage` item comes milliseconds after the accept, and the model probably gets the text within about 1 s, also while a command runs; a running command is not stopped (one observation). | #5, #10: tested; #315: 0.177.4, one run |
| A turn with no later tool boundary | The CLI holds the input and runs it as a new turn right after the running turn: `TurnStarted` with a new ID, then `TurnCompleted { inputs: [it] }`. | One `turn/completed` for the turn; the text came as a second `userMessage` item after a text item. | #5: tested. #10 run 3: tested with a short text; a long text stream **not tested** |
| No active turn | The line becomes a queued input that runs as the next turn. The supervisor never writes it then (7.2 rule). | `-32600 no active turn to steer`: `InputsCancelled` (the driver knew no turn: `NotSteerable`). | #5, #10: tested |
| A wrong turn | Not possible: the CLI has one queue. | `-32600 expected active turn id …`: `InputsCancelled`. | #10: tested |
| A compaction turn | The driver never steers in a step (7.2). | -32600 `cannot steer a compact turn` with `error.data.codexErrorInfo.activeTurnNotSteerable.turnKind: "compact"`: `InputsCancelled`. The driver reads `error.data.codexErrorInfo`. | Codex: #315, tested on 0.177.4 |
| The interrupt with a queued steer | `cancel_queued: true` gives `command_lifecycle` `cancelled` for the input, and the reply lists it in `cancelled`: `InputsCancelled`. Each input that started also gets `cancelled` at the end of the interrupted turn: the driver takes the dropped inputs from the `cancelled` list of the reply (or `cancelled` with no earlier `started`), never cancels an input that the `result` lists in `user_message_uuids`, and puts each started steer in the `inputs` of the `TurnCompleted`. A lost `started` line must not end one input two times. | By the item. A steer whose `userMessage` item came before `turn/completed`: the thread keeps the text and the next turn sees it (#315), so the driver puts it in the `inputs` of the `TurnCompleted` of the stopped turn (the delivery goes `done`). A steer with no item before `turn/completed`: not seen on 0.177.4, **not tested**; the driver sends `InputsCancelled` before the `TurnCompleted` (the delivery goes `pending`), so that a text that may be lost goes again. | #5, #315: tested. Codex: #315 for the item case |
| Two steers in one turn | Both go to the same tool boundary, `started` in the order of the write; one `result` lists both | Two `userMessage` items in the order of the steers; one `turn/completed` | #315: tested |
| A steer while a permission request waits | **Not tested**; the supervisor does not do it (7.2) | The deny reason is sent as a steer after `decline` (#12, tested one time); a steer while a request is open: **not tested**; the supervisor does not do it | |
| A steer in a turn of the CLI (#195) | **Not tested**. M4 does not do it (7.2): the urgent delivery goes in the next turn | Not applicable: Codex starts no turn by itself | |
| The match of a steer to its item | `uuid` of the line, `command_lifecycle` | `clientId` of the `userMessage` item = `clientUserMessageId` of `turn/steer`. An item with `clientId: null` is not a steered input (the input of `turn/start`, or the M3 deny-reason steer, which sends no ID). | #315: tested on 0.177.4 |
| Current CLI versions | 2.1.341: tested (#315) | 0.177.4: tested (#315) | `docs/drivers.md`, "M4 live checks" |

The Codex driver (issue 2.3, #323) adds these details to the Codex column:

- The match. An input starts at the first `userMessage` item (`item/started` or `item/completed`) whose `clientId` is the input ID and whose `turnId` is the turn of the steer. Each other item changes nothing: `clientId: null`, an item of another turn (also a late item of an ended turn), a repeat.
- Each end of a turn with steered inputs that have no item gives `InputsCancelled` for them before its `TurnCompleted`: `turn/completed` of each status, and an end that the driver forces (a process exit, a turn message that the driver cannot read). So Codex never gives row 15 of 7.6.
- `NotSteerable` (nothing written) also covers: a turn of `prompt` with no `turn/started` yet, a turn that Codex started alone (#200), a turn that got `turn/interrupt` (Stop turn, or an overflow of the event queue), an input ID that the turn already has, and more than 64 steered inputs that wait for their item in one turn. A late or a stale turn is never the active turn of the parser, so a steer there is `NotSteerable` too.
- The driver keeps the input and writes the line under one lock of the shared process state. A write that fails returns `Exited` and gives no event for the input (row 13 of 7.6). An error answer that comes after the end of the turn gives nothing: the turn end already cancelled the input.
- The start check takes the route of `DriverContext.route`: the factory passes it to the driver (a one-line change of `drivers/codex/factory.rs`).

The Claude parser has the steered inputs since M1 (`StreamParser::on_steer`, the fixtures `turn-control/steer-tool`, `steer-text`, `steer-priority-now`; `docs/design.md`, section 5.4). The Claude driver writes the line and calls `on_steer` (issue 2.2).

Known limit of the Claude driver (issue 2.2): when the `started` line of a steer and the `result` line of its turn are both lost (the `result` too large to read, #170), the parser cannot read `user_message_uuids`, so the steer stays "held" although the model got it. The CLI never starts it again: the second time limit of "steer held" (7.6, row 22) returns it to `pending`, and the model gets it a second time. It needs two lost lines in one turn.

### 7.4 The hub

- `post_message` with `urgent: true` (the human only; the bus sends `urgent: false` always). The hub refuses, with `InvalidArguments` and a text for the composer, in this order (`check_urgent` in `hub/validate.rs`, after the M1 checks): a sender that is not the human ("only the human can send an urgent message"), a room that is not `running` ("an urgent message needs a running room; resume the room first"; a closed room gives `RoomClosed` first, rule 1), the kind `fyi` ("an fyi message cannot be urgent; select another kind"), a `to` with no member other than the sender ("an urgent message needs a recipient"). Else the message is stored with `urgent = 1` and routed by rule 3 of PRD 7.2 as each message.
- After the commit, the hub calls `SupervisorLink::urgent(member)` for each agent delivery of the message, after the `wake` of M1. The code path: `Hub::post` (`hub/actor.rs`) adds each such member to a new list `After.urgents`, and `Hub::apply` calls `urgent` for each one after the loop of `After.wakes`. Issue 0.1b builds this glue for real: the fill reads `urgent` of the stored message, so it does nothing until issue 2.1 (`hub/routing.rs`, `store/hub.rs`) stores urgent messages.
- `HubCommand::ClaimUrgent { member, input, reply: Reply<Claim> }` calls `claim_urgent_deliveries`. The batch has `items` only: `roster`, `brief` and `you` are `None`, and `finish_revs` writes nothing for it (no `input_revs` entry). The revisions reach the agent in its next delivery turn (design-m2 7.1, design-m3 8.5). It has no guardrail gate and no `close_decided`; a removed member and a room that is not `running` give `Claim::Nothing`. A batch emits `MemberChanged` with the new pending count; a dropped reply returns the batch to `pending` as `ClaimDeliveries` does.
- A claimed urgent delivery is `in_turn`, so the member is in `turn_slots` while the steer is open. The member already runs a turn then, so this takes no new slot.
- The deliveries of the batch are `in_turn` with the input ID of the steer. `FinishInputs` treats them as each other input (design 3.3).
- A steer starts no turn. It does not count against "turns per agent per hour" or the room turn budget, and takes no turn slot (PRD 7.5). The hub counts a turn at the finish of its inputs with a turn ID (`finish_inputs` in `hub/actor.rs`: one count for each call). So the supervisor finishes the inputs of a turn and the steered inputs that ended in it in **one** `FinishInputs` call. The Claude turn that runs a held steer (7.3) is a turn of the agent: its own `TurnCompleted` gives its own `FinishInputs`, and it counts as each turn counts (PRD 7.5).
- Depth: a message that the agent sends later in that turn gets the highest depth of the turn inputs plus one (PRD 7.1). The urgent message of the human has depth 0.

```rust
pub trait SupervisorLink { /* M1 to M3 */ fn urgent(&self, member: MemberId) {} }
pub enum HubCommand { /* M1 to M3 */
    ClaimUrgent { member: MemberId, input: InputId, reply: Reply<Claim> },
    DeleteRoom { room: RoomId, reply: Reply<DeletedRoom> },   // section 8.3; the hub does not call the supervisor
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

New hook files `supervisor/machine/steer.rs` and `supervisor/actor/steer.rs` (issue 0.1b makes them with stubs and the dispatch, as in design-m3 6.3). New inputs and effects:

```rust
pub enum MemberCommand { /* M1 to M3 */
    Urgent,
    ReleaseKeyRoute { provider: ProviderId, reply: oneshot::Sender<()> },   // section 6.3
}
pub enum Input { /* M1 to M3 */
    Urgent,
    UrgentClaimed(InputId, Option<TurnBatch>),   // None: nothing to claim, or held
    Steered(InputId, DriverResult<()>),
    ReleaseKeyRoute,                             // section 6.3; the actor checks the provider first
}
pub enum Effect { /* M1 to M3 */
    ClaimUrgent(InputId),
    Steer(InputId, TurnBatch),         // the actor renders it (7.5) with a new marker; Debug shows the seqs only
    SteerTranscript { turn: TurnId, input: InputId },   // the `steered` row of 7.7; a record effect
    DropHandoffNote,                   // #311, section 13.1
}
pub struct MachineSetup { /* M1 to M3 */
    pub last_route: Option<Route>,   // MemberStatus.route (6.3)
    pub start_limit: Duration,       // Limits::start; the time limit of "steer held" (rows 15, 21, 22)
}
pub enum SupervisorError { /* M1 to M3 */ Timeout(usize) }   // release_key_route (6.3)
```

**The hook points** (issue 0.1b puts each call in the glue; the later issues fill the hook files):

| Hook | Where the glue calls it | What it does |
| --- | --- | --- |
| `steer::on_input(machine, input, out)` | `machine/mod.rs`, `handle`: the arms of `Input::Urgent`, `UrgentClaimed`, `Steered`; `on_event`: `DriverEvent::InputsCancelled` (as `Input::Driver`); `on_effect_failed`: `ClaimUrgent` and `Steer` (as `Input::EffectFailed`) | The rows below |
| `steer::on_turn_completed(machine, &turn, &turn_id, stop, inputs, out) -> SteerTurnEnd` | `machine/mod.rs`, `on_turn_completed`, in the path of a turn that the machine started, before the M1 effects. `&turn` is the open `Turn` that the glue took (issue #352: the hook reads its input and its rate limit) | Rows 14, 15, 15a. `SteerTurnEnd.finish`: the ended steered inputs, which the glue adds to the one `FinishInputs` of the turn (7.4); the hook gives their `SteerTranscript` rows (7.7). `SteerTurnEnd.held`: row 15; the glue keeps the member `running` and gives no `after_turn`. `SteerTurnEnd.returned` (issue 3.1): a late held turn (rows 16 and 21) ended interrupted or failed; the glue returns the turn input and `finish` with `Retry { count_attempt: false }` and the turn ID, and the turn is no progress. A `returned` turn that failed with a rate limit also gets the M2 hold: the hook sets it (issue #352). With `release_owed`, the hook gives the `FinishInputs` of the held input itself (6.3) |
| `steer::on_turn_started(machine, &turn, out) -> bool` | `machine/mod.rs`, `on_turn_started`, before the M1 rows | Row 16. `true`: the hook took the turn, and the M1 rows do not run |
| `steer::on_timer(machine, out) -> bool` | `machine/mod.rs`, `on_timer`, before the M1 rows | The time limit of `steer_held` (rows 21, 22). `true`: the timer was that limit |
| `steer::after_step(machine, out)` | `machine/mod.rs`, `step`, after `advance` | With `want` and the row 1 condition: `ClaimUrgent`, and `want = false` (one claim for each `want`). This one place covers each change back to a plain delivery turn (an approval answered, a stop that did not come, a step that ended), so no other file needs a call |
| `steer::on_turn_aborted(machine, out)` | `machine/mod.rs`, `abort_turn` and `end_open_work` | Rows 13 and 19: the open turn ends with no `TurnCompleted` (an exit, an error, a stop, a shutdown). The hook gives one `FinishInputs(steered inputs and the input of an open call, None, Retry { count_attempt: false })` itself (issue 3.1: no event names them, so the M1 exit rules of the turn input do not apply) |
| `session::on_release_key_route(machine, out)` | `machine/mod.rs`, the arm of `Input::ReleaseKeyRoute` | Sets `release_owed` by the rule of 6.3 |
| `session::release_gate(machine, out) -> bool` | `machine/mod.rs`: the first line of `advance` (before the checks of `Stopped` and of a pending call: the hook checks both); `try_ready`, when the launch is complete (after the `OpenSession` of an adopted session and after `new_session` is set; before `PromptFirstTurn` and before `idle`), in each order of `SessionReady` and `Started` or `Resumed`; the `Claimed` arm, for a non-empty batch of the open claim | `DropDriver` at the first moment with no turn and no step (6.3). `true`: it gave `DropDriver`, and the caller gives no other effect. In the `Claimed` arm the glue then returns the batch (`claim = None`, `FinishInputs(Retry { count_attempt: false })`) |
| `session::on_session_ready(machine, route, out)` | `machine/mod.rs`, the `SessionReady` path, before `Machine.route` takes the new route | `RouteChanged`; clears `release_owed` on `Subscription` (section 6.3) |
| `session::on_effect_failed(machine, effect, out)` | `machine/mod.rs`, `on_effect_failed`: `DropHandoffNote` | #311 (13.1): the backoff of design 4.2 |
| `context::on_step_turn_started(machine, &turn, out) -> bool` | `machine/mod.rs`, `on_turn_started`, after `steer::on_turn_started` and before the M1 rows (issue 1.3) | #307 (13.2): a `TurnStarted` during a compaction or handoff step is a turn of the CLI. `true`: the hook took the turn |
| `Machine.route` from `MachineSetup.last_route` | `machine/mod.rs` (`Machine::with_setup`); `actor/mod.rs` fills it from `MemberStatus.route` where it builds `MachineSetup` | Section 6.3 |
| `actor::steer::{claim, steer, transcript}` | `actor/mod.rs`, the arms of `Effect::ClaimUrgent`, `Steer`, `SteerTranscript` | The effects. A failed `SteerTranscript` is a record effect: the machine only logs it |
| `actor::steer::stored_input(actor, &input) -> Option<String>` | `actor/mod.rs`, `begin_turn`, for the input of a delivery turn that is not the last prompt | Row 16: the stored text of a held steer for `turns.input` |
| `actor::session::drop_handoff_note` | `actor/mod.rs`, the arm of `Effect::DropHandoffNote` | #311 (13.1) |
| `MemberCommand::Urgent`, `ReleaseKeyRoute` | `actor/mod.rs`, `on_m3_command` (the M3 path of a command) | Push the input; `ReleaseKeyRoute` of another provider is answered at once; else it answers after the step of its input |

**The order of inputs.** The actor runs the effects of a step one at a time and pushes their results to its `ready` queue. It reads a new driver event only when `ready` is empty (`Actor::run` in `actor/mod.rs`). `ClaimUrgent` waits for the hub inside the effect, and `Steer` calls the driver with `side_call`, which returns after the write. Thus `UrgentClaimed` and `Steered` reach the machine before each driver event that comes after the call, also a `TurnCompleted`. A `TurnCompleted` that the driver read before the steer write is in the event channel, not in `ready`: the machine sees it after `Steered`, and the driver treats the steer by its rules (Claude: the line is held as the next turn; Codex: an error result gives `InputsCancelled`). The machine test of each row checks this order with a scripted actor.

`SteerPart` (the state of `steer.rs`): `want: bool` (an `Urgent` came while the member could not steer), `call: Option<InputId>` (one claim or steer call at a time), `steered: BTreeSet<InputId>` (accepted, not ended), `steer_held: bool` ("steer held": a `TurnCompleted` ended with a steered input that the CLI holds as its next turn), `start_limit: Duration` (from `MachineSetup.start_limit`).

Issue 3.1 (#324) builds `SteerPart` with this shape. It is private to `steer.rs`; only `steer_held()` is `pub(super)`:

- `steered: Vec<(InputId, Vec<Seq>)>`, in the order of the steers. The `seq` of each message of the batch goes to the `Turn` of row 16, as the `seq` of a claimed batch does. Row 16 runs the first held input.
- `steering: Option<(TurnId, Vec<Seq>)>`: the turn that the open `Steer` went into. `Steered(Ok | Timeout)` adds the input to `steered` only when that turn still runs; else the input goes back with no attempt.
- `held_interrupted: bool`: row 21 ran; the next `Timer` is row 22. Issue #352: the interrupt of row 21 is recorded here only. It sets no stop flag (`control.rs`), so the stop flag holds only a Stop turn of the human.
- `returned: Vec<InputId>` (at most 8): the inputs of the calls that an aborted turn returned before their answers came. A late `UrgentClaimed` or `Steered` of such an input changes nothing.
- `Machine::on_stop_turn` (`control.rs`) treats a held steer as a running turn (row 18): one line, `|| self.steer.steer_held()`.

**The finish of an input that did not run (issue 3.1; the rule of the orchestrator for #324, newer than rows 13 and 19).** Each steered input that ends in no `TurnCompleted` goes back to `pending` with no attempt and **no turn ID** (`FinishInputs(inputs, None, Retry { count_attempt: false })`): a `Retry` with a turn ID sets `counted = 0` on the turn row. This applies to a refused steer, `InputsCancelled`, an exit or an error (rows 13 and 19), a stop, a shutdown, the release (15a) and row 22. So `on_turn_aborted` gives this `FinishInputs` itself and returns nothing. An input that a `TurnCompleted` lists joins the one `FinishInputs` of that turn (row 14), with the M1 outcome of the turn. The machine has no clock: the time limit is `WakeAt { at: None, after: start_limit }`, and the `Timer` after it is the limit. `WakeAt` is the one wake timer of the actor: a new one replaces the timer of a hold. The name is not `held`, so that it is not confused with the member state `held`.

"Can steer" (the condition of row 1): `running` in a delivery turn (not a turn of the CLI, not a step, not a first turn); no stop asked; no open permission request; `Capabilities.steer`; no `call`; no `steer_held`; no `release_owed` (6.3).

| # | State | Input | Next | Effects |
| --- | --- | --- | --- | --- |
| 1 | can steer | `Urgent` | `running` | `ClaimUrgent(new id)`; `call = id` |
| 2 | `running` with a `call` | `Urgent` | same | `want = true` |
| 3 | `running` in a turn of the CLI (#195) | `Urgent` | same | `want = true`. No steer (7.2). At the end of the turn the member claims as from `idle`, and that claim takes the urgent delivery; `want` is cleared there |
| 4 | `needs_approval`, a step, `starting`, the member state `held`, stop asked, `steer_held`, `release_owed` | `Urgent` | same | `want = true`; `after_step` claims when row 1 holds again |
| 5 | `idle` | `Urgent` | as `Wake` (M1) | The normal claim takes the urgent delivery |
| 6 | `error`, `stopped` | `Urgent` | same | None |
| 7 | can steer except `call` | `UrgentClaimed(id, Some(batch))` | `running` | `Steer(id, batch)`; the actor renders it with `render_steer_input` |
| 8 | any | `UrgentClaimed(id, None)` | same | `call = None` |
| 9 | not "can steer except `call`" (a stop was asked, a request opened, the turn ended) | `UrgentClaimed(id, Some(_))` | same | `FinishInputs([id], Retry { count_attempt: false })`; `call = None`; `want = true` |
| 10 | any | `Steered(id, Ok)` | same | `steered += id`; `call = None`. The `SteerTranscript { turn, input: id }` comes at the end of the turn when its `TurnCompleted` lists the input (7.7) |
| 11 | any | `Steered(id, Err(NotSteerable \| Unsupported \| TurnRunning))` | same | `FinishInputs([id], Retry { count_attempt: false })`; `call = None` |
| 12 | any | `Steered(id, Err(Timeout))` | same | As `Ok`: the line can be written. The driver ends the input (7.2 rules) |
| 13 | any | `Steered(id, Err(Exited))` | as the M1 exit row | `FinishInputs([id], None, Retry { count_attempt: false })`: no event names the input. Then the M1 exit row for the turn input |
| 14 | `running` | `TurnCompleted { inputs }`, each `steered` input in `inputs` (or none steered) | as M1 to M3 | M1 effects, with one `FinishInputs` for the turn inputs and the steered inputs; `steered -= inputs`; `want = false` |
| 15 | `running`, no `release_owed` | `TurnCompleted { inputs }`, a `steered` input not in `inputs` | `running`, `steer_held` | M1 effects of the ended turn; `WakeAt { at: None, after: start_limit }`; the member does not claim. The next `TurnStarted` is the turn of the held input (Claude, 7.3). Codex never gives row 15: each Codex steer ends in the `inputs` of its turn or with `InputsCancelled` (7.3) |
| 15a | `running`, `release_owed` | the same | as M1 to M3, then the release | M1 effects of the ended turn; `FinishInputs(held inputs, Retry { count_attempt: false })`; `DropDriver` (6.3). No `steer_held`. The held input ends with `Exited`, already back in `pending` |
| 16 | `steer_held` | `TurnStarted { id }` | `running` | `BeginTurn(id, trigger: Delivery, input: the steered text)`; `steer_held = None`. With a Stop turn of the human during the hold (row 18, before or after row 21): the stop stays, and the machine sends `Interrupt` again for the turn that started (issue #352); the Stop turn rules end it (`done`). After row 21 with no Stop turn of the human (a late held turn; the owner may change this rule): the turn runs with no stop flag (its requests are handled as normal). Its end: `Completed` gives `done` and the turn counts; interrupted or failed (the late effect of the interrupt of the machine) returns its input with no attempt, with the turn ID so that the turn does not count, and the turn is no progress. A failed end with a rate limit also gives the M2 hold (`held`, no claim; issue #352). A Stop turn of the human during the turn stops it by the Stop turn rules |
| 17 | any | `InputsCancelled { inputs }` | same; `steer_held` with no steered input left gives `idle` | `FinishInputs(inputs, Retry { count_attempt: false })`; `steered -= inputs` |
| 18 | `steer_held` | `StopTurn` (design-m3 10.2) | same | `Interrupt` (Claude sends `cancel_queued: true`); the stop flag is set. The CLI did not start the input: row 17. It started: the Stop turn rules of a running turn. The stop flag stays at row 16, also after row 21 (issue #352) |
| 19 | `steer_held` | the member is removed, the room closes, `Shutdown` | as M1 to M3 | The M2 stop of the member (`StopDriver`). The held input goes back with `FinishInputs(held inputs, None, Retry { count_attempt: false })`; a removed member's deliveries go `failed` with no attempt, a closed room's go `pending` (M2 rules) |
| 20 | `steer_held` | the room pauses, the room turn budget or the hourly turn limit is reached, a rate limit | no change | No effect: the held turn runs (see below) |
| 21 | `steer_held`, the limit passed, no `Interrupt` sent | `Timer` | same; a second `WakeAt { at: None, after: start_limit }` | `Interrupt` (with `cancel_queued`); `held_interrupted = true`, and no stop flag (issue #352: the flag is for a Stop turn of the human). Then row 17 (the CLI cancels the input) or row 16 (a late held turn: see row 16) |
| 22 | `steer_held`, the second deadline passed | `Timer` | `starting` (issue 3.1) | `FinishInputs(held inputs, None, Retry { count_attempt: false })`; a member warning "The CLI did not run an urgent message; the agent starts again"; `SetStatus(starting)`, `DropDriver` and a new launch (`Resume` or `Start`). The claim after the launch takes the input |

**A missing row (a note for issue 3.1, from the review of PR #344).** `steer` can also return `Protocol` (a call after a dropped call, after `shutdown`, or a driver whose member left the shared Codex process) and, on Claude, `NoSession`. Rows 10 to 13 name no row for these errors. Issue 3.1 adds the row: the input goes back to `pending` with no attempt (`FinishInputs([id], Retry { count_attempt: false })`; `call = None`), as row 11. Each other error of `steer` (and a failed `Steer` effect) takes the same row.

**How issue 3.1 builds rows 5, 9, 13, 15a and 22.**

- Row 5 and row 9 in `idle`: the machine runs its `Wake` row, so the normal claim takes the urgent delivery (with `want = true` for row 9 in each other state).
- Row 8: `call = None`. When `want` is set, `after_step` claims again in the same step, with a new input ID.
- Row 13: the steered input goes back with no attempt (the rule above), then the M1 exit row runs (`exit_seen` when a driver call is pending).
- Row 15a also covers a release that comes while a steer is held: the release gate (6.3) drops the driver in `advance`, and `after_step` puts the `FinishInputs` of the held input before that `DropDriver`.
- Row 22: the held input goes back with no attempt, `MemberWarning`, then the machine launches again at once (`SetStatus(starting)`, `DropDriver`, `Resume` or `Start`). "`idle` with no driver" would wait for ever: the machine starts no driver by itself, and the next claim of an idle member gives its batch back when no driver is live.

**A held steer and the guardrails (decision 8; the owner may change this rule).** The supervisor learns of a pause or a limit only from the answer to a claim (design-m3 8.2), and the CLI starts a held input right after the `result` of the running turn (7.3). An interrupt after the `TurnCompleted` thus races with a turn that the CLI already started, and a late interrupt stops a turn that the model already got. So the rule is: **a held steer runs as one turn, also when the room was paused, the room turn budget or the hourly limit was reached, or a rate limit came while the steered turn ran.** At most one turn for each held steer runs past the guardrail. It counts as a turn (7.4). Its deliveries stay `in_turn` from the urgent claim to the end of the held turn, so the member keeps its turn slot of the hub (`turn_slots`) for that time, and the room limit on concurrent turns (PRD 7.5) is not exceeded (issue 2.1, review of PR #342). After it, the member claims as normal, and the hub answers with the hold. The exception is the API-key release (6.3, row 15a): with `release_owed` the held input never runs on the old process; it goes back to `pending`. A rate limit makes that turn fail as each rate-limited turn (M2 rules: its inputs go back to `pending` with no attempt). Stop turn (row 18) and the removal of the member (row 19) do stop it. The UI shows nothing extra: the urgent message is in the timeline, and the turn shows in the transcript.

- "Stop turn" (design-m3 10.2): the deliveries of the stopped turn that started go to `done`. The steered inputs that did not start come back as `InputsCancelled` and go to `pending` with no attempt (PRD 7.4). They then start the next turn of the member as normal deliveries (decision 8). On Codex a steer starts milliseconds after the accept (7.3, #315), so after a stop a Codex steer is almost always `done`, and the next turn sees its text in the thread.
- The deliveries of a held steer (a held input on Claude) stay `in_turn` until their turn ends. A crash resets them to `pending` (AGENTS.md startup rule).
- **The time limit of "steer held".** The CLI starts a held input at once in each recording (7.3). If it does not, the member must not stay `running` with deliveries `in_turn` for ever. The limit is `Limits::start` of the supervisor (the limit of a launch), from the `TurnCompleted`: then `Interrupt` with `cancel_queued` (row 21); after a second `Limits::start` with neither `InputsCancelled` nor `TurnStarted`, `DropDriver` (row 22). The input goes back to `pending` with no attempt both times.
- The termination property of the machine (design 4.2) runs with `Urgent`, `UrgentClaimed`, `Steered`, `InputsCancelled`, `ReleaseKeyRoute` and the timer of `steer_held`.
- The actor renders the text, writes the transcript row and calls `driver.steer` with `side_call` (`actor/mod.rs`), as it calls `interrupt`: no turn call is pending while a turn runs.

### 7.7 Transcript

A steer adds one turn event of kind `TurnEventKind::Steered` (text `steered`, section 3.3) to the running turn, with the payload `{ "inputId": …, "text": … }`. The text is the stored copy of the rendered input with no marker, as `turns.input` holds the input of a turn (`redact_marker_with`). The drawer shows it like the folded input of the turn, labelled "Urgent message". A held steer that runs as its own turn has its text in `turns.input` and no `steered` row. Issue 3.1 (review of PR #350, P3-1): the machine cannot know at the steer that the CLI will hold the input, so the `steered` row comes at the end of the turn whose `TurnCompleted` lists the input, after the other rows of that turn. An input that goes back to `pending` with no attempt (cancelled, refused, an exit, a late held turn that was interrupted, and, issue #352, a rate-limited turn that lists it) has no `steered` row; it shows as the input of a later turn. A failed turn that lists the input and counts an attempt keeps its `steered` row: the model got the text in that turn, and the retry shows it again as the input of the next attempt, as the input of each failed turn shows in both turns. Thus each urgent message shows one time for each delivery attempt that the model got (issue #352). A note for issue 4.3: the `steered` row is the last row of its turn, not at the time of the steer.

### 7.8 Interplay

| With | Rule |
| --- | --- |
| Approvals | No steer while a request is open; `want` waits for the answer. The deny reason of Codex stays a driver steer (M3) and is not a delivery. |
| Compaction, handoff, apply steps | No steer. The urgent delivery stays `pending` (PRD 8.4) and goes in the next turn. |
| Pause, turn limits, rate limit | A paused room gives no urgent claim. A turn limit or a rate-limit hold makes the member `held`: no steer. A steer into a running turn is not stopped by a turn limit, because it starts no turn. A held steer on Claude runs as one turn past a pause or a limit (7.6, rows 15 to 20; the owner may change this rule). |
| A turn of the CLI (#195) | No steer. The urgent delivery goes in the next turn (7.6, row 3). |
| Stop turn | Section 7.6, rows 17 and 18. |
| Removal of the member, close of the room | Section 7.6, row 19. |
| The API-key release (6.3) | With `release_owed`, no steer goes out ("can steer" is false; `want` waits for the new driver). A held steer never runs on the old process: at the `TurnCompleted` the held input goes back to `pending` and the driver goes (row 15a). |
| Moderator | An urgent message needs a recipient, so it never needs routing. The human can name the moderator. |
| Edit (design-m3 10.1) | No effect: a steer does not apply settings. |

## 8. Export and delete room (PRD 11.8, 12; decisions 5 and 7)

### 8.1 Content

Decision 5 (the owner): the export holds the timeline **and the full transcripts** of the agents. A transcript holds tool inputs and outputs, for example the content of files and the output of commands. It can hold secrets. The export UI and the README say so (8.2).

| Part | Fields |
| --- | --- |
| Header | `format: "aichatrooms.room-export"`, `version: 1`, the app version, the export time |
| Room | name, brief, repo path, base branch, state, guardrail settings, created time |
| Members | name, role, kind, moderator flag, provider, model, effort, permission preset, branch, worktree path, joined seq, removed time. No token hash, no session ID, no vendor session ID, no `status_json`. |
| Messages | seq, from name, to names, kind, body, reply to, depth, urgent, routing state, created time |
| Routing decisions | seq, decided by name, action, to names, note, time |
| Room events | the kind and the payload of `RoomEventView`, at seq, time |
| Transcripts | for each agent, in join order, each turn (`TurnExport`, section 4.2): trigger, state, start and end time, token counts, the stored input (`turns.input`: the copy with no marker), and each turn event in `idx` order: text, tool call (name and input), tool result (ok and summary), error, permission (tool, decision, by), steered (the stored text) |

Rules:

- The transcript part holds what the drawer of the agent shows. It holds what the agent read and wrote in its turns. That is the owner's choice.
- Never in an export: a member token or its hash, an environment value, a session ID, the `input_json` of an `approvals` row (the "Never log" list of `docs/drivers.md` names the `can_use_tool` input; the tool input of the same call is in the tool call row of the transcript), and each output of the "Never log" list of `docs/drivers.md` (PRD 12). The store holds none of these outputs in `turns` or `turn_events`, and a test searches an export for the markers of each one.
- JSON: one object with the parts above. Field names in camelCase, as the bindings. The transcripts are an array of members, each with an array of turns.
- Markdown: a heading with the room name and the brief, a member table, then each message as `### #41 "impl" to "reviewer" (task)`, its body in a fenced block, and each room event and decision as one italic line at its seq. Then `## Transcripts`, one `### "impl"` for each agent, one `#### Turn 3 (delivery, completed, <time>)` for each turn, the input in a fenced block, a tool call as one line with the tool name and its input in a fenced `json` block, a tool result as one line with its summary, a text in a fenced block. Each fence is one backtick longer than the longest backtick run of its text. A name is written with the quoting of PRD 7.4.
- The core writes the file to a temporary name in the same folder, page by page (`room_transcript_page`, 10 turns a page; 100 before the results of 256 KiB of #490), then renames it. Mode 0600. A failed write removes the temporary file.
- **As built (issue 4.1).** `export/mod.rs` has `write_room(store, room, format, path, header)`, the shared row filter `Item` (each turn event kind gives only the fields of the table above: the `id` of a tool call, the `approval` of a permission row and the `inputId` of a steered row are left out), and the writers `markdown.rs` and `json.rs`, which write the head, one page at a time and the tail. The temporary file is `.aichatrooms-export.<16 hex digits>.part` in the folder of the target (a short fixed name, so that a long target name still fits), made with `O_CREAT | O_EXCL | O_NOFOLLOW` and mode 0600 (`process::platform::create_private_file`, one `open` with no `.await`, so the clean-up guard exists before the next `.await`). The rename replaces a link at the target itself, so no write goes through a link. A drop of the command future at any point removes the temporary file. A page of turns that holds the `after` turn of its own read is an error (`ExportError::NoProgress`): the export stops and does not write the same turns again. JSON: `members[]` has `id` (the room events name members by ID), and each entry of `transcripts` is `{ memberId, name, turns }`; each turn event is `{ kind, … }` with the fields of the table. Each agent (each member that is not the human, also a removed one) has an entry, also with no turn. A turn of a member that joined after the read of the timeline is left out. Times: JSON has Unix milliseconds, Markdown has ISO 8601 in UTC. The names and each text of a payload outside a fenced block (also the `decision` and `by` of a permission row) use `supervisor::turn_input::quote` (PRD 7.4) with the Markdown characters escaped.

### 8.2 Commands and the warning

- `export_room { roomId, format }` → `ExportReceipt | null`. The core opens the save panel (section 6.5) with the name `<room slug>-<YYYY-MM-DD>.md` or `.json`, reads `room_export` and the transcript pages, writes, and returns the path. `null`: the user cancelled.
- `export_room_to(core, room, format, path)` is the plain function under the command. Tests call it with a temporary path. It is not a command.
- As built (issue 4.1): `export_room_with(core, panel: &dyn export::SavePanel, room, format)` is the body of the command. The command gives `DialogPanel` (the Rust side of the dialog plugin, in `spawn_blocking`); tests give a stand-in. An unknown room opens no panel.
- **The warning.** The Export control (room actions and the Data group) shows, before the save panel opens, the text: "The export holds the full transcripts of the agents: file contents, command output, paths and branch names. It can hold secrets, for example keys in a file that an agent read. Check it before you share it." The README section "Export a room" has the same text. The text is `export::EXPORT_WARNING` in the core and `EXPORT_WARNING` of `src/core/exportWarning.ts` in the UI; `src/core/exportWarning.test.ts` checks that the core, the UI and the README agree.

### 8.3 Delete room (decision 7)

The owner chose: delete for a closed room only; the worktrees stay on disk.

- `delete_room { roomId }` → `null`. Only a `closed` room (`InvalidRoomState` else). The command (`commands/data.rs`) runs two steps, in this order:
  1. `SupervisorHandle::forget_room(room, members)` (new, `supervisor/mod.rs` and `manager.rs`). The command reads the member IDs of the room first (each member, also a removed one), because the manager keeps actors by member and does not know their room. The manager:
     - removes the members from `pending_starts` and from `early_retries`, and clears `restart_requested` of their `crashed` entries, so that `on_task_end` starts no new actor on rows that go;
     - sends `Shutdown` to each actor of these members that still runs (a closed room stops its actors, but a stop can still run);
     - does not wait in its loop: it keeps one waiter for the call and answers it from `on_task_end` when no task of these members is left (owner `Actor`, `Cleanup`, `EndSession` or `Forward`);
     - at `Limits::shutdown` of the supervisor after the call, aborts each task of these members that is left (the drop of a driver stops its CLI process through `process/`), waits for the aborts to end, and then answers `Ok`. The delete then goes on: no task of the room is left.
     Issue 0.1b builds it for real.
  2. `HubCommand::DeleteRoom`: the hub checks `closed` again and calls `delete_room` of the store in one transaction, then forgets its memory of the room and its members (`last_turn_depths`, `slot_waiters`, `deadlines`, and the `input_revs` of the `in_turn` inputs that it read before the delete), then emits `room://deleted`.
- The hub never waits for the supervisor: an actor that stops can need the hub (`FinishInputs`), so a wait in the hub task could lock both. That is the reason for the order in the command.
- A reopen between step 1 and step 2 makes step 2 fail with `InvalidRoomState` (the room is not closed). A reopen and a second close between the two steps is a race that leaves actors that stop while the rows go. The dialog of the UI is modal, so the UI cannot make it. It is accepted.
- Deleted with the rows: the messages, deliveries, routing decisions, room events, turns, turn events, sessions, approvals (also the "Always allow" rules of the members: they are `approvals` rows), the members and the room.
- **What the delete guarantees (issue 2.1, review of PR #342; the owner may change it).** The write connection has `PRAGMA secure_delete = ON`, so SQLite overwrites the deleted content with zeros. After the commit, `delete_room` runs `PRAGMA wal_checkpoint(TRUNCATE)`: the overwritten pages go into the database file, and the WAL file is emptied. Then the text of the room is in neither the database file nor the `-wal` file (a test checks both for a marker in a message body, a turn input, a turn event and an approval input). The checkpoint is best effort: when a read is open at that moment, it is incomplete, old page copies stay in the WAL file until the next checkpoint (at the latest the close of the store), and a warning goes to the log. A failed checkpoint does not fail the delete. Not covered: backups of the data directory (Time Machine and others), copies on the disk that the file system keeps after an overwrite, the log files (message bodies and tool inputs are there only at debug level), the worktrees and their git history, the scratch folders until the command removes them, exported files, and the session files of the CLIs (`~/.claude`, `~/.codex`), which the app never writes. The confirmation text and the README must not promise more than this.
- After the commit, the command removes the scratch folder of each member (`<data dir>/scratch/<member id>`: `SCRATCH_DIR` in `state.rs`, made by the launch of the actor). An error there is only logged.
- **As built (issue 4.1).** Before step 1 the command reads the room: an unknown room gives `not_found`, and a room that is not `closed` gives `InvalidRoomState` before `forget_room` (a forget stops actors, so a running room is never forgotten). An error of `forget_room` (`Stopped`, or a later `Timeout`) stops the delete before the hub: no row goes while an actor of the room can still run. After `forget_room` the command revokes the bus token of each member (`BusEndpoints::revoke`): an actor that the manager aborts at the limit never reaches its own revoke (the abort drops it before `drop_driver`), so its token would stay valid in the `TokenTable` (a test with the real Claude driver and the fake CLI showed it). Since issue #347 the manager also revokes the token when the task of an aborted or a panicked actor of a forgotten member ends (`on_owned_task_end`). Then it waits at most 10 s until no live child process (`ProcessManager::live_children`) belongs to a member: the drop of an aborted driver stops its process in a thread of `process/`. A process that is still live is logged and its row stays for the startup sweep. Only then step 2.
- Worktrees stay on disk (PRD 8.7). The confirmation lists them: "Delete the room "x"? The app removes its messages, transcripts and approvals. The worktrees stay on disk: <paths>." The worktree delete of M2 stays a separate action of each member, before the delete.
- The `child_processes` rows of the room's members with an end time are deleted. A row with no end time stays for the startup sweep.
- While a `forget_room` waiter is open, the manager starts no task for its members: `start_actor` and the end of a cleanup start no actor, `retry` answers `UnknownMember`, and a stop starts no end of a session row (issue 0.1b).
- **An abort at the limit.** An actor that the manager aborts at `Limits::shutdown` gets no cleanup and no `crashed` entry (its rows go). Its deliveries can stay `in_turn`. When step 2 of the delete then fails (a reopen), only the next start of the app resets them to `pending` (AGENTS.md startup rule). This is accepted: the abort comes only for an actor that is stuck in one step.
- **The data directory and the scratch folders.** `Core::data_dir()` gives the data directory (`None` in tests of the commands that build a core with no data directory). The scratch folder of a member is `Core::data_dir()/SCRATCH_DIR/<member id>`.

## 9. The settings page (PRD 11.8)

The page keeps one column of groups. Issue 0.1b splits `SettingsPage.tsx` into one component for each group (section 14.3), so that parallel issues do not edit one file.

| Group | Content | Commands |
| --- | --- | --- |
| Providers | For each provider: name, status line, path with its source ("found on your PATH", "set in Settings", …), Choose CLI… and Use automatic, version with the untested warning, login state with the login command, route, the toggle "Use my API key when there is no subscription login" (decision 1) with its warning, the probe warning, the catalog note. One "Check again" button. | `list_providers`, `choose_cli_path`, `clear_cli_path`, `get_provider_settings`, `set_api_key_fallback` (issue #357) |
| Defaults for new agents | M3 values. New: for each role preset, the provider, the model (from `list_models` of that provider) and the effort (the levels of the model). | `get_agent_defaults`, `set_agent_defaults`, `list_models` |
| Defaults for new rooms | The guardrail limits of PRD 7.5, with the ranges of the room settings dialog. | `get_room_defaults`, `set_room_defaults` |
| Notifications | Five toggles (decision 6, and the API-key route of 6.3) and "Send a test notification". | `get_notification_settings`, `set_notification_settings`, `send_test_notification` |
| Data | The database path and size, the log folder, "Show in file manager" for each (the label was "Show in Finder" until #541), and Export room (a room select, the two formats, the warning of 8.2). | `get_data_info`, `reveal_data_dir`, `export_room` |

Rules:

- A change of a default changes no agent and no room that exists (PRD 11.8).
- A new agent gets the values of `roles` of its role preset: provider, then model (kept only when `list_models` has it; else the provider default and the note "The default model is no longer offered"), then effort (kept only when the model has the level). The fill is in `AgentForm` (`src/features/agentForm/`), at the choice of a role preset. The fill sets only the fields (provider, model, effort) that the user did not change in this form (orchestrator decision, review of PR #355): a field that the user chose before the role, or after an earlier fill, stays; a provider or a model that the user chose keeps the provider, and then the model and the effort of the default (which belong to its provider) do not apply; an effort that the user chose while the model list loads stays. One status line under the model select names what the fill set ("The default of this role set the provider …, the model …, the effort …."), with the note of a model that the list lacks, or of a list that could not be read ("The model list could not be read, so the form uses the default model of the CLI."). The wizard and Add agent (`src/features/members/AddAgent.tsx`) already pass `defaults: AgentDefaults` to the form, so they need no change. Issue 4.3 owns the fill.
- The wizard fills the guardrails of a new room from `room_defaults`. Issue 5.1 owns this fill (`src/features/wizard/`).
- "Show in file manager" uses the Rust side of `tauri-plugin-opener` (`reveal_item_in_dir`). The webview gets no opener permission.
- **As built (issue 5.1).** Each group is one file in `src/features/settings/`; `NotBuilt.tsx` is gone, so a failed read of the kind `internal` shows the error and Try again. Providers: the toggle "Use my API key when there is no subscription login" shows its warning before the click; a click to turn it on first shows a question with the cost ("Each turn of an agent on the key costs money on your own API account …"), with the focus on Cancel, and sends nothing until the user clicks "Use my API key"; Escape cancels; off sends at once. Use automatic shows only for `source: setting` (issue #357: a `configured_path_missing` status has `source: override` when the variable names the missing file, and Use automatic cannot change that); `source: override` shows that the variable wins.
  - **The whole map (review of PR #354, P0-1).** `set_provider_settings` writes the whole `ProviderSettings` map, so a map that the UI built from an old read can turn the key of another provider on again. Thus `CoreActions.setApiKeyFallback(provider, on)` replaces `saveProviderSettings(settings)`: (a) one change of the provider settings runs at a time in the app (`setApiKeyFallback`, `chooseCliPath`, `clearCliPath`; `UiState.providerChange`); a call while one runs rejects with `invalid` and sends nothing, so no request waits in a queue; the group blocks each key toggle, each "Use my API key" button, Choose CLI… and Use automatic meanwhile; (b) the controller reads `get_provider_settings` at the time of the send, changes only that provider, and writes; a failed read sends nothing and rejects (issue #357 replaces (b): the controller sends `set_api_key_fallback { provider, on }` with no read and no map, and the core changes one entry under its lock, section 6.3); (c) after the write, also after an error, it reads again; while the last read failed (`settingsErrors.providerSettings`), the group shows the error with Try again and blocks each key toggle, so the UI never acts on a value that it could not confirm; (d) Choose CLI… and Use automatic send only the provider ID, never a key value. `ProvidersGroupProps` gets `change`, `settingsReadFailed` and `onDismissResult` (14.3).
  - **The change in the state (round 2, P2-1).** `UiState.providerChange` holds the change that runs (provider and kind) and the last result of each provider (its kind and the core error, or none). The group shows them from the state, not from its own state, so a settings page that the user closed and opened again during a change shows "Turning off…" and then the result (the core text and the stored value). A result stays until the user clicks Dismiss or starts the next change.
  - **No time limit in the UI (round 2, P3-1).** The core bounds `set_provider_settings` (`Limits::start` for the release) and `clear_cli_path`, and Choose CLI… waits for the user to close the panel, so the UI sets no time limit of its own. A change that never returns keeps the controls blocked until a reload of the window, which clears the lock (the core wrote first, so the next change reads the new value).
  - **The gap that stays.** The core still takes the whole map. The app has one window and one controller, so the rules above cover each writer of today. A core command that changes one provider (for example `set_api_key_fallback { provider, on }`) would close the gap for a second writer.
  - **The error of a key change (P2-1).** The core can write and then fail (the timeout of 6.3). The group shows the text of the core, then the stored value of the read after the change ("The stored setting is now on." or "… off."), or "The app could not read the stored setting." when that read failed. It never says "not changed".
- **As built (issue 5.1), the other groups.** Defaults for new agents: the preset help comes from `texts.presetHelp` and `texts.settingsNote` of each provider (the group no longer imports `PRESET_HELP` or `CLAUDE_SETTINGS_HELP`). The role editor keeps a saved model that `list_models` lacks and marks it "no longer offered"; a new provider clears the model and the effort; a new model keeps the effort only when the model has it. Data: the warning of 8.2 shows above "Export room…" and describes the button. The wizard fills the guardrails from `roomDefaults` at its start, and again when the value arrives later, until the user changes a guardrail or uses a template.
- As built (issue 4.1): `reveal_data_dir_with(core, which, reveal: Arc<dyn Reveal>)`; the command gives `OpenerReveal` in `spawn_blocking`, tests give a stand-in. `which` is only `"database"` (the database file) or `"logs"` (the log folder); another value is `invalid`, and a missing item is `not_found`. `DataInfo.databaseBytes` is the size of the database file and its `-wal` file.

## 10. Notifications (PRD 7.5, 11.8; decision 6)

### 10.1 Design

- `notify::Notifier` wraps the `EventSink` of the core: it passes each `UiEvent` on, then gives it to `rules::decide`. The rules keep a small state (the last quiet flag of each room, the last state of each member, the open approvals) and return `Option<NoticeDraft>` with IDs only (room, member, kind). No hub or supervisor change.
- **The names.** The events hold IDs (`ApprovalChanged` holds an approval and a member ID). The notifier gets a clone of the read `Store` at its start. Before it sends a notice, after the merge window of 10 s, it reads the room name and the member name with one read (`Store::room` and the member row). A room or member that is gone (a delete) gives no notice. The read runs in a task of the notifier, never inside `EventSink::emit`, so the event path never waits for the store.
- **The path from a command.** `notify::Notices` (issue 0.1b: `notify/mod.rs`) is the trait of the notices that a command sends itself: `send_test`. `Core::notices()` gives it; `CoreParts::with_notices` sets it, and the default is `NoNotices` (it answers `NotifyError::NotBuilt`, which the command maps to `NotImplemented`). Issue 4.2 builds the notifier in `state::start` and gives it to the core with `with_notices`.
- `desktop.rs` sends the notice with the Rust side of `tauri-plugin-notification`. It asks for the permission of the OS one time, at the first notice or at "Send a test notification".
- A notice goes out only when the main window is not focused. When it is focused, the UI shows the same facts: the approvals tray, the member cards, the room head and the timeline. While the view "Agents" hides the timeline, the button Chat shows the new messages, the messages that wait and an open close proposal (`docs/design-agent-view.md`, section 3.1).

| Kind | Trigger | Text |
| --- | --- | --- |
| Approval needed | `approval://changed` with a new open request | `"<room>": "<agent>" needs approval` |
| Agent error | `member://changed` to `error` from another state | `"<room>": "<agent>" stopped with an error` |
| Guardrail hit | `room://event` `DepthCapped`, `TurnLimitHit`, or `Paused` with the reason "turn budget" | `"<room>": a guardrail held a message` and the kind |
| Room quiet | `room://changed` with `quiet` from false to true | `"<room>" is quiet` |
| API key in use | `room://event` `RouteChanged` with `route: ApiKey` (section 6.3) | `"<room>": "<agent>" now uses your API key` |

Rules:

- The owner chose the defaults (a): approval, error, guardrail and API key on; quiet off. The owner chose the text (d): a notice holds no message body, tool input, path, model output or token. It holds only the room name, the agent name and the kind.
- At most one notice for each room and kind in 10 s. More events in that time make one notice with a count ("3 approvals wait").
- A click on a notice brings the app to the front (the macOS default). Opening the room from the click is **not tested** with the plugin and is not in M4.
- Each kind has its toggle in the settings. "Send a test notification" sends one notice with the text "Notifications work", also when the window is focused.

### 10.2 As built (issue 4.2, #328)

- **The wrap.** `CoreConfig::with_notifier(desktop)` (`state.rs`; a test uses `with_notifier_options(desktop, options)` for a short window). Before the recovery (step 3), `Core::start_with` reads the state of the last run (`StartState::read`). After the recovery and before the provider service and the hub (steps 4 to 6), it makes `Notifier::start(events, store, desktop, start, options)`, and gives the notifier to the core as its sink and, with `CoreParts::with_notices`, as its `Notices`. Its task is a task of the core.
- **The stop.** `Notices::close` (a default method that does nothing; the notifier stops its task). `Core::shutdown` calls it first, so that the wait for the tasks of the core in step 3 does not wait for the notifier, and the stops of the agents give no notice. The stop also ends a store read or a desktop call that waits. `state::start` gives `TauriDesktop`; `start_in` and the tests give none, so `Core::notices` stays `NoNotices`, and `send_test_notification` returns an internal error "this core has no notifier" (not `NotImplemented`: the stub is built).
- **`emit`.** `Notifier::emit` makes a `rules::Signal` (IDs and states only: no body, input, path or name), passes the event unchanged to the wrapped sink, then puts the signal in a bounded queue with `try_send` (1024 places). A full queue loses the signal (one warning, a count in `Notifier::lost`), never the event. Thus the order, the lanes and the resync of `TauriSink` do not change, and a resync of the UI gives no notice: the notifier sees each event at `emit`, before the lanes.
- **The state of the last run.** Before the recovery, the core reads each room (`quiet`) and each member (state and `route`) from the store (time limit 5 s; on a failure the notifier starts with no state). The recovery sets each agent of an open room to `starting`, and each actor goes `starting`, then to its state. So a seeded member "settles": its `starting` states are not a change, and its first other state is compared with the state of the last run (a member in `error` that fails again gives no notice; a member that was `idle` and now fails gives one). The quiet notice needs a `running` member of the room since the room was last quiet, so a room that gets quiet again after a restart with no work gives no notice. A room or member that the rules see for the first time gives no notice for that first state. Thus a restart gives no second notice for a room that was quiet, a member in `error` or a member on the API key. The startup closes each open approval (`close_stale`), and a closed approval gives no notice. A room event gives a notice only once for each row ID.
- **The API-key notice and #347.** The rules keep the members that gave the API-key notice. A `RouteChanged(ApiKey)` of such a member gives no second notice; a `RouteChanged(Subscription)` takes the member out. A stored `route: ApiKey` at the start puts the member in. Thus the repeat of #347 (a reopen writes no route) gives no second notice. A stop of the core between the event and its `SetStatus` (6.3) still gives a second notice.
- **The merge.** The first draft of a room and kind opens a window of 10 s; the notice goes at its end (trailing), with a count when the window has more than one draft. Two notices of one room and kind are at least 10 s apart. Over all rooms and kinds, at most 4 notices go in each 10 s; a window over the limit waits and merges with later drafts of its room and kind.
- **The check at the end of the window.** A fact can end in the window. Before the send, the rules keep only the requests that are still open, the members that are still in `error` or still on the API key, and a room that is still quiet; the count shows only what is left, and nothing left gives no notice. A guardrail is an event and stays.
- **The send.** At the end of the window the task reads the settings (`Store::notification_settings`: a toggle applies to the next notice), the room (`Store::room`) and, when the text names one agent, the member (`Store::member`). A missing row gives no notice. Each read and each desktop call has a time limit of 5 s; a failure gives no notice and a log line, never an error of the sink.
- **The focus.** The task checks the focus of the main window when a draft comes (a draft while the window is focused is dropped: the badges show it) and again before the send. The test notice skips the check.
- **The permission.** On the desktop, `tauri-plugin-notification` 2.8 does not ask the OS: `permission_state` and `request_permission` give `Granted` at once. The notifier calls the permission check before each notice and the request one time in each run (only for `Prompt`). A `Denied` (or a `Prompt` after the one request) stops each notice (one log line). The test notice then returns the error kind `invalid` with "The OS does not permit notifications from the app. Turn them on in the notification settings of the OS, then try again."; a failed post returns `unavailable` with "The app could not show the notification: <reason>.". On macOS the OS itself decides at the first posted notice; a denial there is silent (the plugin posts on a task of its own and drops the result).
- **The texts.** The texts of the table. A count: `"<room>": <n> approvals wait`, `"<room>": <n> agents stopped with an error`, `"<room>": guardrails held <n> messages (<kinds>)`, `"<room>": <n> agents now use your API key`. The guardrail kinds are "depth cap", "turn limit" and "turn budget". A name loses its control, bidi, zero-width, other format, tag and annotation characters (a line or paragraph separator becomes a space), a `"` becomes `'`, and it has at most 60 characters. The title of each notice is the product name (the default of the plugin).
- **Tests.** `notify::rules` (unit tests: each trigger, each toggle, the merge window of 10 s, the texts) and `tests/notify.rs` (the real hub and store with a recording stand-in desktop: the approval notice, the privacy check with a marker body and input, the focus, the toggles, the merge, the global limit, a fact that ends in the window, a deleted room, a restart with the real recovery, #347, a full queue, the permission and its one request; and a real core from `Core::start_with(...with_notifier_options(..))`: a `FakeProvider` request on Ask gives exactly one notice, and the shutdown ends in time with the instance lock free).

**Not tested:** a notice of a bundle with an ad-hoc signature on macOS 27, and the permission prompt text. Live check L3 looks at both (owner step, no turn). In a dev run (`tauri dev`) the plugin posts as the Terminal app (`com.apple.Terminal`); only the bundle posts as the app.

## 11. Installer and release build (PRD D4, D5, 5 (a), (f), 14; decision 2; #33)

### 11.1 The release build

- `pnpm release:mac` runs `CI=true tauri build --bundles app,dmg --target aarch64-apple-darwin -- --locked` with the release profile. `pnpm bundle` stays the debug build of CI, but the bundle setting `signingIdentity: "-"` applies to it too: since issue 3.3 the debug bundle also has an ad-hoc signature with the hardened runtime (`flags=0x10002(adhoc,runtime)`). It has no `get-task-allow` entitlement, so a debugger cannot attach to the debug bundle. `dev:app` does not change. `bundle.macOS.minimumSystemVersion` is `15.0`: the Gatekeeper steps of the README ("Done", then "Open Anyway" in Privacy & Security, with no Control-click Open) are the steps of macOS 15 and later, the job runs on macOS 15, and the agent of issue 3.3 tested on macOS 27. Tauri 2 itself needs macOS 10.15, and an Apple silicon binary needs 11.0. The owner can lower the value after a test on an older macOS. `CI=true` makes Tauri skip the Finder AppleScript of the DMG step (`--skip-jenkins`), which sets the icon layout of the DMG window: on a developer machine that script waits for an Automation permission of macOS (seen by the agent of issue 3.3), and GitHub Actions sets `CI=true` anyway. So a local build and the job make the same DMG, with the default layout of the DMG window.
- The version is `version` of `src-tauri/Cargo.toml`. `tauri.conf.json` has no `version` key, so Tauri reads Cargo. The release workflow fails when it runs from a tag that is not `v<version>`.
- Apple silicon only for v1 (the machine of the owner). A universal build is a later change of one flag and a second Rust target. The owner did not answer this point; it stays the recommendation.
- `.github/workflows/release.yml`: by hand only (`workflow_dispatch`). A tag does not start it (issue #497): the publish of the draft makes the tag `v<version>`, and until 29 December 2026 that tag started a second release build. After a push of a tag by hand, start the run with `gh workflow run release.yml --ref v<version>`. The first job `version` (Linux, `contents: read`, issue #497) stops a run that would make a draft when the version has a published release, or has a tag and the run is not from that tag. It does not see an old draft: delete an old draft of the same version before the run. Then three jobs (two before issue #361; now more, see the last point of this list). The job `build` (macOS) installs, runs `pnpm check:ci` and `pnpm release:mac`, checks the signature (since #361 also the hardened runtime: `runtime` in the flags of the code directory, and no entitlement), makes the release files, checks the DMG (`hdiutil verify`; mounted read-only: `codesign --verify --deep --strict` of the app in it and its `CFBundleShortVersionString` against the version), runs the smoke test (11.3) on the app in the DMG, and uploads the files as a workflow artifact. The job `attest` (Linux, issue #361; permissions `id-token: write` and `attestations: write` only, no checkout, no build code) downloads the artifact, checks `SHA256SUMS`, and makes a build provenance attestation of the DMG with `actions/attest-build-provenance` (pinned by commit). The job `release` (Linux) runs after `build` and `attest`, downloads the artifact, checks it with `sha256sum -c SHA256SUMS`, and makes a draft GitHub release with the `.dmg` and `SHA256SUMS`. `SHA256SUMS` finds a damaged download only; `gh attestation verify` (README) checks that this workflow built the DMG. A person installs the draft and publishes it. The DMG of the release has a name with no space (`AI-Chatrooms_<version>_aarch64.dmg`), because GitHub changes a space in the name of a release file, and `SHA256SUMS` uses that name. The job uses no cache (no Rust cache, no pnpm cache): a release build starts from the lockfiles only.
- Least permissions: the workflow has `permissions: {}`. The job `build` has `contents: read`: it runs each piece of third-party build code (npm packages, cargo build scripts, proc macros), so it never gets a write token. Only the job `release` has `contents: write`, and it runs no checkout and no build code. Each third-party action is pinned to a full commit SHA, with the version in a comment.
- `workflow_dispatch` starts only a workflow file that is on the default branch (`develop`). The orchestrator decided that the agent of issue 3.3 does not run the job and makes no tag and no release: the PR has no temporary `push` trigger. After the merge, the orchestrator starts the job by hand one time on `develop` (Actions, Release, Run workflow). That first run is the acceptance run of the job, and its draft release is the build of F1.
- Signing (decision 2, the owner: ad-hoc now; Developer ID and notarization after v1): the job signs ad hoc (`signingIdentity: "-"`). The job keeps the code path for a Developer ID: it signs with one and notarizes only when the secrets `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` are set. All six or none: some but not all is an error of the job. An empty secret is not exported: an empty identity would replace `-` (vibe-code `app.md`, section 8). The job sets the secret values only in the environment of the Developer ID build step, and only when all six are set. The step that chooses the signature gets only `true` or `false` for each secret (`secrets.X != ''`). No secret is set in v1. The job checks the result with `codesign --verify --deep --strict`, and on the ad-hoc path it checks `Signature=adhoc`.
- A cost of the ad-hoc signature: each new build has a new signature, so macOS can ask again for each protected folder (Documents, Desktop, Downloads) after an update (`docs/drivers.md`, "macOS permission prompts"). The README says so.
- No App Sandbox (PRD 5 (f)). Tauri signs with the hardened runtime by default (`bundle.macOS.hardenedRuntime`), also for the ad-hoc signature: `codesign -dv` gives `flags=0x10002(adhoc,runtime)`. The app needs no entitlement: it starts native CLIs as separate programs and has no JIT runtime of its own. The release build of issue 3.3 started and stopped with it (11.3), so the Developer ID path changes only the identity. The F0 spike bundle had no hardened runtime, so F1 is the first Finder start of a hardened build.
- No automatic updater in v1 (decision 11). `v0.2.0` has one (section 11.4).
- Windows and Linux: M4 has no package for them. The first release adds previews: the job `windows` (`docs/windows.md`, "The release build", from 24 December 2026) and the job `linux` (section 11.5, from 28 December 2026). The macOS job is now `macos`. Each of the three build jobs needs the job `version`, and the jobs `attest` and `release` need the three build jobs.

### 11.2 The Finder launch (#33)

The product rules of #33 are in the code since M1 (`cli_env`: the probe, the discovery order, the stripping after the probe, the working directory of each agent). What stays open is the evidence:

- A double-click in Finder. The spike used `env -i open` and launchd.
- A first start of a downloaded app: quarantine and Gatekeeper.
- A Tauri app with a window, and the release data directory.
- A working directory in Documents, Desktop or Downloads: the folder prompt of macOS.

#33 is a release blocker, so the evidence comes in three steps, as early as each build exists:

| Step | Wave | What the owner starts | What settles what |
| --- | --- | --- | --- |
| F0 (issue 0.4) | 0 | The spike bundle `spikes/target/SpikeFinder.app`, built by the agent of issue 0.2 with `finder/build-app.sh --label finder --turns none` (no turn; `spikes/README.md`, "Run the Finder launch spike (#33)"). The owner double-clicks it in Finder and sends the checked lines of its log. | Pass (parent `/sbin/launchd`, about 13 variables, the short `PATH`, no terminal variable, `probe 1: ok`, `authMethod="claude.ai"` and `Logged in using ChatGPT`, no `TIMEOUT`, no prompt): the double-click gives the same environment as the `env -i open` start, so the M1 rules of `cli_env` hold for a Finder start. Fail: issue 3.2 must change `cli_env` before it merges, and the orchestrator opens a bug in wave 1 with the log lines. |
| F1 (issue 3.3) | 3 | The first draft release of the release workflow: the DMG downloaded in the browser (quarantine), the app dragged to Applications, then a double-click. No room, no turn. | The first start with Gatekeeper ("Open Anyway"), the window, the release data directory. The log lines "a provider is checked" (they exist since M1) show, at the default level, `provider`, `install` (`installed`, `not_found` or `configured_path_missing`), `missing_flags`, `credential` and `usable` of each CLI. F1 passes for a CLI that the owner has installed and logged in with `install="installed"`, `missing_flags=0`, `credential=subscription` and `usable=true`, and with the line "the login-shell probe is complete". They have no path and no source of the path: the path is only in the DEBUG line "the CLI of a provider is found". Issue 3.2 adds `source` to the INFO line (its draft has the note); if 3.2 is merged before F1, F1 also reads `source`. Else the source of the path from a Finder start waits for L3. A failure here is a bug of issue 3.3 or of `cli_env`, found two waves before the end. |
| L3, L4 (issue 6.1) | 6 | The release candidate, with the full Providers group and a room | The "done when" of M4, the notification, the folder prompt (section 15.3). #33 closes with L3. |

**The scrub of the owner's log lines.** The lines that the owner sends hold the CLI paths and the data directory, so they hold the home folder and the user name. The repository is public. Before a line goes into `docs/drivers.md`, a PR or an issue comment, the agent replaces the home folder with `~`, the user name with `<user>`, and the host name with `<host>`, and keeps no e-mail address, plan value or ID. The orchestrator checks the diff for each of these before the merge.

The README gets an "Install" section: download the DMG, drag the app to Applications, the first start with an ad-hoc signature (System Settings, Privacy & Security, Open Anyway), the CLIs and their logins, and the folder prompt text of `docs/drivers.md`, "What the product must do", item 6. It also says: a log at `RUST_LOG=debug` holds message bodies and tool inputs, up to 50 MiB on disk (section 12).

### 11.3 The smoke test

The release job starts the built app as the user would, with no shell environment, and a temporary data directory: `/usr/bin/env -i /usr/bin/open -n --env AICHATROOMS_DATA_DIR=<tmp> <app>`. It waits at most 60 s for the line "the core is ready" in `<tmp>/logs/aichatrooms.log` (section 12). It reads the pid from that line and stops the app with `SIGTERM` to that pid (the app handles it, as a quit). It does not use `osascript`: that can need an Automation permission on the runner. Before the stop it lists the child pids of the app (`pgrep -P <pid>`: the watchdog). It waits at most 20 s, then checks that the app pid and each child pid are gone (by pid, never by name). The test starts no agent and no CLI turn. `open --env` is from the macOS manual; the job checks that the variable reached the app (the line "data directory" names the temporary directory). Before the signal, it checks that the pid runs an executable of the bundle (`ps -o command=`), and the pid of "the core starts" must be the same pid. After a failure it sends `SIGKILL` only to a listed pid that still runs an executable of the bundle. The script is `scripts/release-smoke.mjs` (`pnpm release:smoke [--isolated] [--keep] [<app>]`), with an overall limit of 120 s. On a developer machine, `--isolated` also gives the app a throwaway `HOME`, `AICHATROOMS_NO_LOGIN_SHELL=1`, and for each CLI of the built-in catalog the override variable `AICHATROOMS_CLI_<EXECUTABLE NAME>` (names from `providers.json`, the rule of `override_variable`) set to a path that does not exist. A configured path that does not exist is an error, not a fall-through to `/opt/homebrew/bin` or `/usr/local/bin`, so the app runs no login shell, finds no CLI and runs none. The webview still writes to `~/Library/WebKit/<bundle ID>` and `~/Library/Caches/<bundle ID>`: `HOME` and the data directory do not change them. The job does not use `--isolated`: on the runner the app runs the probe and the CLI checks as for a user (the runner has no agent CLI). The agent of issue 3.3 ran the script on its machine against its local release build with `--isolated`. The job runs the script on the app in the mounted DMG. The script stops the app soon after "the core is ready", before the webview has surely loaded: the core writes no INFO line when the UI loads, so the test does not show that the UI loads under the strict CSP of the bundle. F1 shows the window. A later issue can add an INFO line for the first command of the UI and make the script wait for it. `pgrep -P` lists only the direct children, one time before the signal. The run of the job is **not tested** before the first run of the job.

### 11.4 Update notices (decision 11)

**Decided on 28 December 2026 (issue #485): option (B), an updater in the app, for the release `v0.2.0`.** `docs/design-updater.md` is the design and replaces the proposal below. The text below is the record of the question.

**What is built.** The app part of the updater: the check and its switch, the offer, the download, the question about the agents that work, the hold on new work, the install, the restart, `update.json` and the database copy (`src-tauri/src/update/`, `src-tauri/src/store/copy.rs`, `src/features/update/`). `docs/design-updater.md`, section 16, gives the state of each issue, also of the release workflow that signs the update files (U6), the update smoke test (U8) and the fixed macOS certificate (U10). A build whose `tauri.conf.json` has no `plugins.updater` (each build before the commit with the public key of the owner, section 3 of that design) shows "Updates are not set up in this build." and sends no request. The site gives the steps for the user (`site/install.md`, "Updates").

**Not verified** (`docs/design-updater.md`, sections 2.3, 12.3 and 12.4). The automated tests use a fake source and a fake update server on loopback (`tests/update_service.rs`, `tests/update_server.rs`). These points need a real release build:

- On each system: a real install from the app and the restart in the new version, a quit during the install, and a restart in the old version after a failed install. The update smoke test (U8) runs the install and the restart with debug builds on the runners of each system, and a quit during the install (a signal, not the menu) on macOS and Linux (`docs/design-updater.md`, section 12.3). The proof before the release (owner step S4) ran on macOS only, on 1 January 2027: a real install from the app and the restart in the new version passed with a release build (`docs/drivers.md`, "The update proof before `v0.2.0` (#485)"). The owner decided that macOS alone is sufficient for `v0.2.0`. No release build ran a quit during the install or a restart in the old version after a failed install.
- macOS: the folder permissions and the keychain access of the app after an update (with the fixed certificate, the spike app kept both: `docs/design-updater.md`, sections 2.5 and 2.6; a release build is not verified), and the notification permission after an update. The proof of 1 January 2027 showed that a Claude Code child reads its login after an update.
- Windows: `docs/windows.md`, "The in-app updater" and "Not verified on Windows".
- Linux: section 11.5, "Not verified on Linux".

**What the earlier app does.** `docs/reference/vibe-code/app.md`, section 7 ("Updater") and section 8, records it: the updater is `tauri-plugin-updater` (`~2.12`), driven from Rust only through two commands (`update_check`, `update_install`). It fetches `latest.json` from GitHub Releases and checks it with a minisign public key in the configuration. It checks at launch and every 6 hours. Before the install it stops new runs and stops each child process, and it calls `restart()` off the main thread. The release job makes `latest.json` and the signed update files. The updater signing key cannot be replaced. That file says that the macOS update path was "unproven" in the earlier app. It does not say how the UI shows the update, whether the user confirms in a dialog or in a banner, or how the app behaves with an ad-hoc signature after an update. So it confirms the owner's description (the app tells the user, and the user starts the update in the app), but it is not a full specification.

**The same behaviour here** needs:

| Part | Plain notice (A) | In-app update (B), as the earlier app |
| --- | --- | --- |
| Release feed | The GitHub "latest release" of the repository (public API, no key) | `latest.json` in each release, made by the release job (`createUpdaterArtifacts`), with the `.app.tar.gz` and its signature |
| Core | One HTTPS request at start and each 24 h, from Rust; compare the tag with the app version; a setting "Check for updates" (on) | `tauri-plugin-updater` (on the minor of `tauri`), two commands, the stop of each agent with the stop procedure of `process/` before the install, restart off the main thread |
| UI | A banner "Version x.y.z is available" with a link that opens the release page in the browser (opener plugin, Rust side) | The same banner with "Update now", a confirmation that names the running agents, a progress line |
| Signing | None beyond the DMG of today | An updater key pair (minisign). The private key is a GitHub secret, and it cannot be replaced: a lost key ends updates for each installed copy. With an ad-hoc signature, each update can bring back the folder prompts of macOS (11.1), and an update of an ad-hoc app is **not tested** |
| New dependency | An HTTPS client in the core (`reqwest` is in `Cargo.lock` through Tauri, not a direct dependency) | `tauri-plugin-updater` |
| Privacy | One request to GitHub at each check (the IP address of the user) | The same |
| Cost | One S issue (about 1.2 % of a weekly budget) | One M issue for the core and the UI, one S change of `release.yml`, an owner step to make and keep the key, a live check of one update: about 4 % |

**Recommendation, and the working rule until the owner answers (the owner may change it): after v1, then (B) together with the Developer ID signature.** v1 goes to the owner and to developers, who can watch the releases of the repository. (B) with an ad-hoc signature has an unproven macOS path and new folder prompts after each update. (A) is cheap but is more than one small part of an issue, so it is not in the M4 issue list. If the owner wants a notice in v1, the orchestrator adds (A) as one S issue in wave 4 (it owns a new `src-tauri/src/update.rs`, `commands/update.rs`, one setting key and one banner component).

### 11.5 The Linux packages (preview, owner decision of 28 December 2026)

The job `linux` of `.github/workflows/release.yml` builds two files for x64, and the source archive of the AppImage (#619), with the rules of the two other build jobs (no secret, no cache, `contents: read`, pinned actions, the names and the SHA-256 as job outputs):

| File | For |
| --- | --- |
| `AI-Chatrooms_<version>_amd64.deb` | Debian 12 or later, Ubuntu 22.04 or later |
| `AI-Chatrooms_<version>_x86_64.AppImage` | Other distributions with glibc 2.35 or later |
| `AI-Chatrooms_<version>_AppImage-sources.tar` | The source of the GPL and LGPL code of the AppImage (see "The source archive" below); not an installer |

**The runner image.** The job runs on `ubuntu-22.04`, and `ci.yml` runs on `ubuntu-24.04`. A program needs at least the glibc of the system that built it, so the build on 22.04 (glibc 2.35) also runs on the older systems. `pnpm check:ci` runs on both. GitHub deprecated this image on 17 September 2026 and removes it on 17 April 2027 (`actions/runner-images`, issue 14254). Jobs on it fail on 23 March, 30 March, 6 April and 13 April 2027 from 14:00 to 24:00 UTC. A release after that date needs a build in a container with Ubuntu 22.04, or a higher glibc limit.

**The build** (`pnpm release:linux`, `scripts/release-linux.mjs`):

- The Tauri CLI downloads four files for the bundles. It checks the hash of only one of them, and takes another one from a release that changes. The script puts files with a known SHA-256 in the tool cache of Tauri first. The build fails when Tauri downloads a file of its own. The last pack uses a checked `appimagetool` and a checked AppImage runtime.
- The script removes each copy of `libwayland-client`, `libwayland-cursor` and `libwayland-egl` from the AppImage and packs it again. With the copies of the build machine, WebKit cannot use the graphics driver of a newer distribution, and the window stays white (a lesson of the earlier app of the owner, vibe-code #331).
- The script removes the files that the app does not need: the folder of the GObject typelibs (`usr/lib/girepository-1.0/`; only libgirepository reads a typelib, and the AppImage holds none) and each file of the gdk-pixbuf loaders folder that is not a shared object (`io-wmf.a`). The GTK plugin of linuxdeploy copies these folders whole from the build machine (#607).
- `src-tauri/tauri.linux.conf.json` holds the bundle settings of Linux. The package has the name `ai-chatrooms`. It depends on `libwebkit2gtk-4.1-0` and `libgtk-3-0` (Tauri adds both) and on `libc6 (>= 2.35)`, so that an older system refuses the install and not the start. It recommends `git` and does not depend on it: the app starts with no git and shows how to install it, a room with no worktree needs none, and a user can have a git that is not from a package. `apt` installs a recommended package by default.

**What the AppImage holds from other projects** (#607; owner decision of 30 December 2026: "Keep the AppImage and meet the terms"). The AppImage holds files of about 114 Ubuntu 22.04 packages (the libraries that the program needs and that the exclude list of AppImage does not name, with WebKitGTK, GTK and GLib, and data that the GTK plugin copies), and the files of the tools that make it (AppRun, the GTK hook, the static runtime with musl, libfuse, squashfuse, zstd, zlib and mimalloc). `scripts/appimage-notices.mjs` checks each package against the reviewed list `scripts/notices/system.json` (a class and a reason from a reading of its copyright file) and fails the build for a package with no entry, and for a `gpl-library` or `needs-owner` entry with no decision of the owner. The owner accepted the libraries with GPL code in them (JBIG-KIT and the ayatana libraries of the tray) and the GPL code with an exception that applies (GCC runtime, Bison output in WebKitGTK and GStreamer). The AppImage holds the copyright file of each package (`usr/share/doc/<package>/copyright`), and the section "System packages in the AppImage" of its `THIRD-PARTY-NOTICES.txt` (`usr/lib/AI Chatrooms/`) names each package with its version, its files, the Launchpad URL of the source of that exact version and the path of its copyright file, then the tools with their licence texts and their source, the source of the app itself (the tag `v<version>` of the repository), and the issue tracker for a link that does not work. Most copyright files give a short notice and point to `/usr/share/common-licenses/<name>` for the full text (GPL-2, GPL-3, LGPL-2, LGPL-2.1, LGPL-3, MPL-2.0 and others). The run collects each such name from the copyright files in the image, puts the text at `usr/share/common-licenses/<name>` of the AppImage and in the notices, and fails for a name with no text. The texts are those of base-files 12ubuntu4.7, committed in `scripts/notices/system-texts/common-licenses` with their SHA-256, so they cannot drift. The Debian package uses the libraries of the system, so its notices do not have this section.

The class and the decision of an entry belong to the copyright file that a person read. A copyright file with another SHA-256 fails the build, with the text "read the new copyright file, set copyrightSha256 and reviewedVersion, and change the class if the licence changed" (a `gpl-library` entry then needs a new word of the owner). A new version with the same copyright file is only a warning. Ubuntu security updates change versions often, but a copyright file changes only when the packaging of that file changes: the review found four packages with the same file across Ubuntu versions (sqlite3, lcms2, util-linux, gdk-pixbuf). Expect a failure a few times a year, most often for WebKitGTK, which gets new upstream versions in the security updates of Ubuntu 22.04.

GPL libraries run in the process of the app (JBIG-KIT, the ayatana libraries of the tray), so the code of the Linux build must stay under licences that are compatible with the GPL 3. Each licence of `scripts/notices/allow.json` is (its `about` text gives the reason for each one, also for the MPL-2.0 of `option-ext`), and the allow list fails each other licence; a licence of `waitForOwner` must be compatible too (#619). A copyright file that names a copyleft licence, but gives no path in `/usr/share/common-licenses` and no full licence text, fails the build (#619): the AppImage would hold no text of that licence.

**The source archive** (#619). For GPL-3 code and for "or later" code, a link to the source on another server is an accepted way to give the source, while the link works. For LGPL-2.1-only code (`libseccomp2`, and libfuse in the runtime), a strict reading wants the source at the same place as the binary (LGPL 2.1, section 4). So each release holds `AI-Chatrooms_<version>_AppImage-sources.tar` next to the AppImage. After the AppImage, `scripts/release-linux.mjs` calls `scripts/appimage-sources.mjs`. It takes each package of the classes `gpl-library` and `lgpl` that the notices list (in the run of 30 December 2026: 21 packages of 17 source packages), with the exact version of its source package from `dpkg-query`, and:

- asks Launchpad (`api.launchpad.net`) for the publications of that exact version in the primary archive of Ubuntu 22.04. Only a publication in the pocket Release, Security or Updates, with the state Published or Superseded, counts. A version that is only in -proposed, in a PPA or nowhere fails the build, with the name of the package;
- takes the list of files of that publication with the size and the SHA-256 of each one. It must hold exactly one `.dsc` file of that package and version;
- downloads each file from `launchpad.net` (which sends it on to `launchpadlibrarian.net`), checks the size and the SHA-256, and checks that the `.dsc` file names the package and the version and lists each other file with the same size and SHA-256;
- downloads the pinned runtime sources from GitHub (`github.com`, and its download hosts `codeload.github.com`, `objects.githubusercontent.com` and `release-assets.githubusercontent.com`): the libfuse 3.15.0 tarball (the file and the SHA-256 of `scripts/common/install-dependencies.sh` of type2-runtime 20251108) and the source of type2-runtime 20251108 (its libfuse patch and its build scripts). `sourceArchive` of the runtime entry of `system.json` pins each one by URL, size and SHA-256, with the version rule of the runtime notices (`versionsFrom`);
- writes the tar file: `README.txt`, `SHA256SUMS`, `ubuntu/<source>_<version>/` with the `.dsc` file and its files, and `runtime/`, below one top folder with the name of the file.

The script first gets the file list of each source package, with no download, and adds the sizes. Over 1900 MiB it downloads no file. Each download stops at its listed or pinned size, and an answer of the API stops at 4 MiB while it comes. Each try of a request has a time limit for all its redirects and its body (30 s for the API, 5 minutes for a file), and a request has at most three tries. It goes only to a host of these lists, also after a redirect. The whole step has a time limit of 20 minutes (a run of 30 December 2026 took 43 s; the job has 100 minutes, and the build before the step takes 45 to 60). After it, each request that is left fails at once, so the build always prints the list of failures before GitHub stops the job. The build collects each failure and then fails. When Launchpad or GitHub does not answer, the release build fails on purpose (it fails closed, and no switch skips the archive): wait until the service answers again, then start the release run again. Nothing of the failed run is published. Why Launchpad and not `apt-get source` with the signed index of the archive: the index of a pocket holds only the last version of each package, and the runner image holds the versions of the day when GitHub made it. In the run of 30 December 2026, 2 of the 17 source packages had a newer version in the archive (gcc-12 12.3.0-1ubuntu1~22.04.4, whose files left the pool on 16 December, and gstreamer1.0 1.20.3-0ubuntu1.2), so `apt-get source` would fail at most runs. Launchpad keeps each published version. The limit: the check trusts Launchpad over HTTPS, not the signing key of the archive. The size and the SHA-256 of each Ubuntu file come from the same service as the file, and the script does not check the PGP signature of the `.dsc` file (it is the key of an uploader, and the runner has no trust root for it). A wrong answer of Launchpad reaches only the source archive: no step builds, unpacks or runs a file of a source package, and the archive is not a part of the AppImage, the Debian package or the update files. The sum of the source files of that run is 235 MB (230.5 MB of Ubuntu sources, of which gcc-12 has 92 MB, WebKitGTK 45 MB and cairo 42 MB, and 4.6 MB of runtime sources); a release file can have at most 2 GiB, and the script fails over 1900 MiB.

The notices name the file and the release page, and say that the source is at the same place as the AppImage. Each entry of the two classes names its folder in the archive, and the runtime entry names `runtime/`. The Launchpad page of each entry stays as the second place. The archive is not an update file: it has an artifact of its own (`release-linux-sources`) that only the jobs `attest` and `release` download, so the jobs of the update key never get it and `latest.json` does not name it. It has an attestation and a line in `SHA256SUMS`, as each other release file. The smoke test on the runner (`--sources`) unpacks it and checks it against the notices in the mounted AppImage: a folder with a valid `.dsc` file for each package of the two classes, each file at the size and SHA-256 of its `.dsc` file, no other source package, the pinned runtime files, and its `SHA256SUMS`.

**The environment of an AppImage.** The runtime and the start script of the AppImage change the environment of the app: `PATH`, `LD_LIBRARY_PATH`, `PYTHONHOME`, `PYTHONPATH`, `PERLLIB`, `XDG_DATA_DIRS`, `QT_PLUGIN_PATH` and the GTK, GIO, GDK and GStreamer variables point into the image. The login shell of the probe and each CLI got them. `platform::package_env_changes` (`process/platform/unix.rs`) gives the changes back: it removes the entries of the image, and what follows them is the value of the user. The probe (`process/launcher.rs`) and the environment with no probe (`cli_env/service.rs`) use it. git and the CLIs start from the result of the probe. The limit: the start script replaces some variables and does not keep the earlier value: `GTK_THEME`, `GTK_PATH`, `GTK_IM_MODULE_FILE`, `GTK_DATA_PREFIX`, `GTK_EXE_PREFIX`, `GDK_PIXBUF_MODULE_FILE`, `GIO_MODULE_DIR`, `GI_TYPELIB_PATH`, `GSETTINGS_SCHEMA_DIR`, `PYTHONHOME` and `PYTHONDONTWRITEBYTECODE`. A program gets none of them from the app. A value of the user for them reaches an agent only when the login shell sets it. `tests/architecture.rs` checks that only `process/platform.rs` reads the environment of the app, and that the launcher applies the changes.

**The watchdog in an AppImage.** `current_exe` is a path in the mounted image, for example `/tmp/.mount_AI-Ch<random>/usr/bin/ai-chatrooms`. The core reads it one time at each start and stores it nowhere. The mount stays as long as one process holds the pipe of the runtime. The watchdog inherits it, so the image stays until the watchdog did its work after a crash of the core.

Known limit: each child of the core inherits two open descriptors of the runtime, also the login shell, git and a CLI: the read end of that pipe, and the folder of the mount (descriptor 1023). The runtime 20251108 opens them with no close-on-exec, and the core does not close them in a child. A daemon that a start file of the shell starts (for example `ssh-agent`) lives longer than the app. Such a daemon keeps the mount and the process of the runtime until it ends. This comes from the source of the runtime; no test shows it, and the smoke test has no such daemon. The Debian package does not have this limit.

With `--appimage-extract-and-run`, the image is a folder and not a mount: `/tmp/appimage_extracted_<MD5 of the file>`. The runtime leaves this folder after the end (a fault of the runtime 20251108), and the next start uses it again. The name is known to each user of the machine, so the README tells the user not to use the option on a shared machine.

**The smoke test** (`scripts/release-smoke-linux.mjs`; its header gives each step). It starts the app two times on a virtual screen (Xvfb), with stand-in scripts in place of the login shell and the CLIs:

- The first start: the core gets ready, the window is drawn (a screenshot), and `SIGTERM` ends the app through its shutdown.
- The second start: the script gives two processes to the watchdog as an agent and its tool command, and kills the core with `SIGKILL`. The watchdog must kill both.
- After each end: no process of the app is left, and no mount of the image. In each start: the environment that the stand-ins got is equal to the environment that the app started with, but for the variables of the app.

It runs on the runner with the mounted AppImage (FUSE), and in new containers (`scripts/release-smoke-linux-containers.mjs`): the package on Ubuntu 22.04, 24.04 and 26.04 and on Debian 12 and 13, with only the packages that apt installs for it; the AppImage on these five and on Fedora, Arch Linux and openSUSE Tumbleweed, unpacked, because a container has no FUSE. On the package it also checks the fields, the desktop file, the icons, the libraries, and that the removal leaves no file. The artifact `smoke-linux` of the run holds the screenshots and the logs. Look at each screenshot before a release: the test counts colours only.

An AppImage takes GTK 3, the graphics libraries and some base libraries from the system. The containers get what a desktop has. Two of these packages are not in a small install of Debian or Ubuntu: `libgles2` and `libgpg-error0`. With no `libgles2`, the app ends at its start with "Couldn't open libGLESv2.so.2". The default install of GNOME, KDE and Xfce on Debian 12 and 13 and on Ubuntu 22.04 and 24.04 has both (checked in the package lists, not on a real desktop).

**Not verified on Linux.** No person starts the preview on a Linux desktop before the first release (owner decision of 28 December 2026: the owner has no Linux desktop, and Linux ships as a preview):

- The real Claude Code and Codex CLIs: no M0 spike and no live test of M1 to M5 ran on Linux. This includes the sandbox of each CLI, its login, and the stop of a real CLI.
- A real desktop: a graphics card, Wayland, a window manager, the start from the menu, the file panel, a notification, "Show in file manager" (one label for each system since #541), and a screen with a high resolution.
- A real login shell with the files of a user. The probe ran with a stand-in shell in the packages, and with bash and zsh in the tests of CI.
- An update over an older version, and arm64.
- The update from the app (`docs/design-updater.md`, sections 6 and 6.3): the AppImage install and its restart by `platform::start_app_image`, and the `.deb` that reads the key of the AppImage and opens the release page. The only install on Linux is the install case of `tests/update_server.rs` in CI: it writes an AppImage into a temporary folder and starts nothing.
- The owner of the bus connection of each CLI (S1 of #431, `docs/design-agent-identity.md`, section 12). In v0.2.0 the bus runs no peer check on Linux (owner decision O9), so the limit of v0.1.0 stays: an agent that can read the data directory can act as another member.

## 12. Rotating log files (#231, PRD 12)

- Folder: `<data dir>/logs/`, mode 0700. File: `aichatrooms.log`, mode 0600. A debug build uses `.dev-data/logs/`. A test never uses the data directory.
- Rotation by size: before a write would make the file larger than 10 MiB, the writer renames `.log.4` away (deleted), `.3` to `.4`, …, `.log` to `.log.1`, and opens a new `.log`. At most 5 files, 50 MiB.
- One write for each event, with no buffer, so the last lines before a crash are on disk (vibe-code `app.md`, section 7). A `Mutex<File>`. No colour codes.
- The file layer has the same filter as standard error (`RUST_LOG`, default `info`, the `rmcp` cap). The content rules of `logging.rs` apply unchanged, because both layers get the same events. At `RUST_LOG=debug` the file holds message bodies and tool inputs, as standard error does. The README says so (11.2).
- **The data directory is known late.** `logging::init` runs first in `run` (`lib.rs`), before Tauri starts. A release build gets its data directory from the Tauri path API (`app.path().app_data_dir()`) inside `state::start`, after `setup`. So the file layer cannot open its file at `init`:
  - `logging::init` installs the file layer with a writer that has no file yet. Until it gets one, the writer keeps the formatted lines in a small buffer in memory (at most 256 lines or 64 KiB; the oldest lines go first, and one line "<n> early lines were dropped" replaces them).
  - `state::start` calls `logging::attach_file(&dir)` (new) after `instance::claim` gave `Claim::First`, so that a second copy of the app never writes to the file of the first copy. `attach_file` makes the folder, opens the file, writes the buffer, and from then on writes each line to the file. A second call does nothing.
  - When the folder or the file cannot be made, the writer drops the buffer, writes no file, and standard error gets one warning. A start that fails before `attach_file` (for example a second copy) writes no file.
  - The watchdog process (the same binary, `--watchdog`) never calls `attach_file`: it writes no log file. Its errors stay on its standard error.
- The first lines of each start: "the core starts", with the app version and the pid (at `init`, into the buffer), and "data directory" with the path (`state::start`, exists). The line "the core is ready" holds the pid (section 11.3). These lines hold the home folder: a copy for a public place follows the scrub rule of 11.2.
- No new dependency: `logging/rotate.rs` is about 150 lines with its tests, and the buffer about 60.
- The contract that issue 1.2 built (`logging.rs`):

  ```rust
  pub const LOG_DIR: &str = "logs";
  pub const LOG_FILE: &str = "aichatrooms.log";   // older files: aichatrooms.log.1 to .4
  /// `data_dir` is the data directory; the file goes to `<data_dir>/logs/`.
  pub fn attach_file(data_dir: &Path);
  /// The sink of the file layer: the early buffer, then the rotating file.
  /// `&FileLog` is the writer of the layer (one write for each event).
  pub struct FileLog;
  impl FileLog {
      pub fn new() -> Self;                              // the limits above
      pub fn with_limits(limits: FileLimits) -> Self;    // tests
      pub fn attach(&self, data_dir: &Path) -> Attach;   // what `attach_file` does
  }
  pub struct FileLimits { pub file_bytes: u64, pub files: usize, pub early_lines: usize, pub early_bytes: usize }
  pub enum Attach { Attached, Failed, Ignored }          // Ignored: a second call
  /// Tests: only the file layer of `init`, with the filter of `rust_log`.
  pub fn file_dispatch(rust_log: Option<&str>, file: Arc<FileLog>) -> Dispatch;
  ```

  `logging::capture` formats its lines with the same layer as the file (the default format with no colour codes), so each content test of a capture also holds for the file. The file layer has a field format type of its own (`PlainFields`): `tracing-subscriber` keeps the formatted span fields once for each type, so with the type of the standard error layer the file would get its colour codes. A write error of the open file goes to standard error one time, directly (an event from the writer would come back to the file layer). When a rotation fails, the event still goes to the open file, and the next write tries the rotation again; after a failed open of the new file, it tries only the open, so no further old file is deleted. The "dropped" line has the time stamp of the newest dropped line. The file opens for appending. The app owns the `logs` folder: a wider mode becomes 0700 (best effort). A symbolic link in place of the folder or of the file is refused. `process/platform.rs` has the two openers (`open_private_append_file`, `restrict_own_dir`).

### 12.1 The git calls of the app do not trust repository configuration (#360, PRD 12)

The core runs git outside each sandbox, with the environment of the core: `status` at each end of a turn, `inspect_repo` on a folder that the user typed in the wizard, and the worktree steps. An agent can write each file of its worktree. So no git call of the app runs a program or loads code that the configuration of a repository or a worktree names. The one exception is the content filters of the user (the system and global files) at `git worktree add`. The module documentation of `worktree/git.rs` has the same table, and `worktree/tests.rs` has a test for each row that a test can set up.

One function (`command_args`) builds the arguments of each git run: `--no-pager`, the fixed `-c` settings, the `-c` settings of a configuration scan, then the folder. A `-c` setting wins over each configuration file (also an `include` or `includeIf` file), and git passes it on to each git process that it starts. Each run that is not a plain read of refs, attributes or the worktree list (`status`, `git worktree add`, `git worktree remove`, `update-ref`) first runs `git config --null --name-only --show-scope --list` (git 2.26 and later) with the fixed settings, and turns off each configured hook and each filter driver by name. At `git worktree add` only the filters of the system and global files stay.

| Key or mechanism | Decision |
| --- | --- |
| `core.fsmonitor` (also a global value of the user) | `-c core.fsmonitor=false` on each run. |
| `core.hooksPath`, `<git dir>/hooks/` | `-c core.hooksPath=<path>` from `platform::no_hooks_dir`: `/dev/null` on Unix, a new empty private folder for each run in the private folder `git-hooks` of the data directory on Windows, held open with no delete sharing (issue #451; `docs/windows.md`, "Paths"). |
| `hook.<name>.command` (configured hooks, git 2.54 and later; `core.hooksPath` does not stop them) | The scan gives each name `hook.<name>.enabled=false` and `hook.<name>.event=`. |
| `filter.<name>.clean`, `.smudge`, `.process`, with `.gitattributes` in the tree, `info/attributes`, `core.attributesFile`, `attr.tree` | The scan gives each name empty `clean`, `smudge` and `process`, and `required=false`. Exception: at `git worktree add` a filter of the system or global file of the user stays, because the checkout needs it (git-lfs). A filter for which the configuration of the repository or of the worktree defines a program (for example git-crypt, which writes `.git/config`, or `git lfs install --local`) does not run at `git worktree add`, also when the file of the user defines the same name, and `required` is off for it: the worktree then has the stored bytes of such files, with no error. `WorktreeStatus.unconverted_filters` names each such filter that a file of the worktree uses (one `git ls-files -z -- :(attr:filter=<name>)` for each name, which runs no program), and the member card shows "Files that use the filter "<name>" are not converted in this worktree". This is the safe choice of the orchestrator for #360; **the owner may change it** (for example: run such a filter at `git worktree add` after a question). |
| `diff.external`, `diff.<driver>.command`, `.textconv`, `merge.<driver>.driver` | Not reachable: the app runs no diff, log, show or merge. `GIT_EXTERNAL_DIFF` is removed. |
| Submodules and nested repositories | `status --ignore-submodules=dirty`: git runs no command in a nested repository and reads only its `HEAD`, and a changed gitlink still counts as a change (`all` hides a staged gitlink). `-c submodule.recurse=false`. A delete with no force refuses a worktree with a nested `.git` entry (the changes in it are not known). |
| The clean check of `git worktree remove` | git starts its own `status` in the worktree for a remove with no force. That run would get the settings of the scan of the repository only, not of the worktree. The app makes its own check (below) and then always gives git `--force`, so git starts no `status`. |
| The `.git` entry of an agent worktree | Before each run in the worktree, the core checks that `.git` is a regular file (not a folder, not a symbolic link) whose `gitdir:` is a folder directly in `<common dir>/worktrees/`, and whose `gitdir` file names this `.git` file. Else the call fails with `WorktreeError::UnsafeGitLink` (the member card shows it) and runs no git command in the worktree. The run then names the checked folder with `--git-dir` and `--work-tree`, so a later change of `.git` has no effect. |
| A discovered bare repository | `-c safe.bareRepository=explicit`. |
| `safe.directory` | Not changed. The app does not widen it. |
| Transports: `core.sshCommand`, `core.gitProxy`, `remote.<name>.uploadpack`, `.receivepack`, `.vcs`, remote helpers, `protocol.*`, `url.*`, `http.*`, a lazy fetch of a partial clone | The app runs no fetch or push. `GIT_ALLOW_PROTOCOL=` (empty: no transport, over each `protocol.<name>.allow`), `-c protocol.allow=never`, `GIT_NO_LAZY_FETCH=1`. |
| `credential.helper`, `core.askPass` | Only a transport asks. `-c credential.helper=` and `GIT_TERMINAL_PROMPT=0`. |
| `core.pager`, `pager.*`; `core.editor`, `sequence.editor`; `gpg.program`; `alias.*` | `--no-pager`. The others are not reachable: no run of the app opens an editor or signs or checks a commit, and git never replaces a built-in command with an alias. |
| `gc.auto`, `maintenance.auto` | `-c gc.auto=0 -c maintenance.auto=false`. |
| Environment | Each `GIT_*` variable of the agent environment is removed, except `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM` and `GIT_CEILING_DIRECTORIES`. A relative folder of `PATH` is removed. |
| The global configuration of the user | Read, for `core.excludesFile`, `core.autocrlf` and the filters of the user at `git worktree add`. No call needs it for its result, and each setting above wins over it. |
| A value that starts with `-` | The base branch of the room must not be empty, start with `-`, or hold `..`, a space or a control character: else `status` gives no count and the first start fails. A branch of the app must be `aichatrooms/` and parts of ASCII letters, digits, `-`, `_` and `.`. Each command that takes a ref, a branch or a path gets `--end-of-options`. |

**The dirty flag with content filters.** `status` runs with each clean filter off. git then compares a file with a filter attribute with the blob of the index, so such a file can differ with no change (git-lfs and git-crypt store other bytes than the checkout holds). When each path that `status` reports is changed only in the work tree and has a `filter` attribute, `git check-attr -z filter -- <paths>` confirms it, in batches of at most 500 paths and 64 KiB. `check-attr` reads the attribute files only and runs no program. With more than 10 000 such paths, the answer is "changed": a path that is not checked never gives "not known". The answer is then "not known":

- `WorktreeStatus.dirty` is `None` while `exists` is `true` (before, `None` came only with `exists: false`). The member card shows "Changes not known (files with a content filter)".
- `Git::remove` with no force gives `WorktreeError::ChangesNotKnown` (kind `invalid`). The same error comes for a worktree with a nested `.git` entry. Delete worktree asks the second question (the delete with the changes, `force: true`) for an unknown state, and also after the core refused a delete with no force.
- `RepoInfo.dirty` of `inspect_repo` is `false`, and `RepoInfo.error` holds a hint that the app cannot tell whether the filtered files changed.
- A change that no filter explains (a staged change, a new, deleted or untracked file, a change of a file with no filter attribute) still gives dirty.

Each status is thus two git runs (the scan and `status`), one more for each batch of `check-attr` when only filtered paths differ, and one `ls-files` for each filter of the repository configuration. The user of a repository with content filters, such as Git LFS, loses the dirty flag of the filtered files.

**The assumption and its limit.** The scan and the exception for the filters of the user rest on one rule: no agent can write the git folder of the repository (`<repo>/.git`, with `config`, `config.worktree`, `info/attributes` and `hooks/`). PRD 6.4 states it for the Codex sandbox (vendor page). For Claude Code on Ask or Edit in worktree, nothing in this repository tests it yet; the review of #333 asked for a live check (an owner step). An agent with no worktree has the folder of the repository as its working directory, so the git folder is in its folder. The app runs no git call for such a member. In the same repository it runs the worktree steps and the status of the other members: plain reads, and the runs with a scan. If an agent can write the git folder, two gaps stay: the scan and the command are two git runs, so a filter or a hook that the agent adds between them is not off; and a filter that the agent adds to the configuration of the repository runs at `git worktree add` only in that window, because the scan turns off each filter of the repository. Each fixed setting (`core.fsmonitor`, `core.hooksPath`, the transports, the environment) holds also then.

## 13. Carried-over bugs and #293

### 13.1 #311: Start fresh with no open session gets an old handoff note

- Each Start fresh gives `Effect::DropHandoffNote` before its `EndSession` and its `Start`. The actor calls `drop_handoff_note(member)`. Then `start_facts` finds no waiting note, also after a stop of the core. The drop comes also when the machine has an open session: its `OpenSession` can have failed and wait for a retry, and then the `EndSession` ends no row either. With an open row that is ready, or a newest ended row with no note, the drop writes nothing.
- The note of the ended row is cleared, not moved: the user chose a fresh start, and no UI shows old notes. This is an engineering choice with no migration.
- A failed write gives `EffectFailed(DropHandoffNote)` with the backoff of design 4.2. The `Start` does not wait for the write: no input reports the success of a store effect (design 4.2). The machine sends the effect again while the first turn `StartFresh` did not complete (`start_kind` or `resume_kind` is `StartFresh`). After that turn the old note does not matter, and a later handoff writes its own note, which a late drop must not clear. A stop of the core between the failure and its retry is the one window: the next start can get the old note.
- A failed drop is not sent again while the call `EndHandoff` is pending: the actor writes the new note inside `EndSessionWithNote`, before `HandoffEnded` comes, so a drop then would clear the new note (review of PR #341, P3-1).
- The same issue makes `ready_owed` (design-m3 15, P2-6) one slot for each session row (a set of vendor IDs), and corrects the effect order of design-m3 6.4 for Start fresh to the order of the code: `DropHandoffNote`, `EndSession` (with an open session), `SetStatus(starting)`, `DropDriver` (when a driver is left), `Start`.

### 13.2 #307: a turn that the CLI starts during a step

- P2: a `TurnStarted` that the machine did not ask for, during a compaction step, a handoff step or an apply step, is a turn of the CLI. The step keeps its flag. The machine writes `BeginTurn(id, trigger: Cli)` and, at its `TurnCompleted`, `EndTurn` and `FinishInputs(Done)` for its `inputs` (the M1 rules of a turn of the CLI). The step ends by its own result, as before. When the step ends before the turn of the CLI, the member is `running` until that turn ends; then the M1 step to `idle` runs. The rows go into `machine/context.rs` (compaction, handoff: the hook `on_step_turn_started`). An apply step runs in `idle` or `held`, where the M1 row of #195 already takes a `TurnStarted` as a turn of the CLI: issue 1.3 adds only its test (`machine/session.rs`).
- The fix is defensive. A live check that provokes such a turn needs a background task that ends during `/compact`; it is not cheap and is not planned. The case stays **not tested** on the real CLIs. The machine property test of PR #305 removes its avoidance of the input.
- P3: a turn of the CLI before the first turn of a resumed session. One line in `docs/drivers.md` (issue 0.2, the owner of that file in wave 0): no recording shows a turn of the CLI right after a resume; if one comes, the machine takes it as the first turn.

### 13.3 The items of #293

| Item | Place |
| --- | --- |
| Size limits: the role and the prompt (`create_room`, `add_member`, Edit), the brief, the keep text of a compaction, the instructions of an adopted session | **M4**, issue 2.1. Limits in `hub/validate.rs` and the commands: role 200 characters, prompt and brief 32 KB (the body limit, in bytes), keep text 4 KB (4096 bytes). The error names the field and the limit. No cut in the renderer. The constants are `MAX_ROLE_CHARS`, `MAX_PROMPT_BYTES`, `MAX_BRIEF_BYTES` and `MAX_KEEP_BYTES` of `hub/validate.rs`. `validate_new_room` and `validate_new_member` check the role and the prompt, and Edit checks them with `check_edited_texts`; `validate_new_room` and `update_room` (`hub/lifecycle.rs`) check the brief. Edit and `update_room` check only a text that changes: a stored text from before M4 over a limit does not block a change of another setting (review of PR #342); `compact_member` checks the keep text before the supervisor gets the request. The instructions of an adopted session are the protocol card of the role, the prompt and the brief, so these limits bound them. |
| The tray: bidi isolation of the working directory and of file paths | **M4**, issue 4.3 (a path can hide its real end with bidi characters) |
| `settingsOf` trims the prompt and the role | **M4**, issue 4.3 (the UI must not change user text) |
| `MACHINE_PROPERTY_CASES` is not in AGENTS.md | **M4**, issue 0.3 |
| Codex 0.177.4 output kinds with no fixture (`deprecationNotice`, `warning`, `thread/goal/cleared`, `contextCompaction` items) | **M4**, the live test 6.1 records them from a thread of the app (not the adopted thread with history) |
| The scrub of the live tests keeps the path of the throwaway folder of the owner step | **M4**, issue 6.1 (it adds a scrub rule, because 6.1 writes fixtures) |
| Fake: `describe_session` tied to the list capability; permission events in three `Event` step forms; module doc wording; one model only | Later (test code; no wrong product behaviour) |
| Claude driver: a test of the full-queue branch of `queue_line`; `stop_pending` in `end_turn`; two `idle_session()` calls | Later |
| Codex: a test of the `decline` from the too-long arm; two answers to a repeated request id | Later (Codex does not repeat an id in any record) |
| `hub/lifecycle.rs`: a test of the `Conflict` map | Later |
| A handoff turn that hits a rate limit sets no hold | Later (costs one failed delivery turn) |
| The keep text lives only in memory; it is dropped with no notice when a Compact becomes a restart | Later |
| The tray: an `A` after a key release outside; the busy check test; styled markers; "Last line" of a long line; `approval_owner` test cases | Later |
| The drawer: focus of the text boxes; `boxText` and spaces; focus behind the drawer; `inert` at 720 px | Later (accessibility; one UI issue after v1) |
| A bounded automatic retry of an adopted resume that is `SessionBusy` (#308, PR #309); the live check of the "not tested" items of the Codex 0.177 service | Later. The manual Retry works. The check needs the TUI of the owner. |
| The oversize deny on the real CLI; what Claude sends when it cancels a written prompt behind its own turn | Later (expensive to provoke; section 14.2 of `docs/drivers.md`) |
| Scenario assertion gaps of PR #303 | Later |
| A FakeDriver test: a request in the handoff turn is denied with no tray row | Close if a test on `develop` has it (design-m3-issues, the approvals issue, listed it in its acceptance; `machine/approval.rs` has the row). Issue 0.3 checks; else Later |
| A line break inside a slash command (the keep text of `/compact`) | Later. The driver joins the lines of the keep text into one line, so no text is lost (`docs/drivers.md`, "M3 live checks", the M3 live test). A real line break in a slash command stays not tested |
| The C7 wait of 5 s; the Claude window `None` in the first turn; the revoke race (owner accepted); the property case count; the composer and Stop turn items for #282; the checks for #284 and #285; the claude 2.1.341 fixtures; the non-Unicode group variable; `FirstTurn::Handoff.room_name`; the tray row on `NotAnswerable` | Close: done in M3 or accepted. Issue 0.3 checks each "done" against `develop` before it closes #293 |
| The two decisions recorded in design-m3 (8.2 threshold after Resume, 10.1 batch values) | Close, unless the owner objects |

## 14. UI boundary

### 14.1 Commands

| Command | Arguments | Returns | Area |
| --- | --- | --- | --- |
| `post_message` (changed) | `{ roomId, draft: MessageDraft }` with `urgent` | `PostReceipt` | rooms |
| `list_models` (changed) | `{ provider, refresh }` | `ModelOptions` (`models`, `fromFallback`) | providers |
| `list_providers` (changed) | `{ refresh }` | `ProviderStatus[]`. With `refresh`, also `release_key_route` for each provider whose login is back (6.3) | providers |
| `choose_cli_path` | `{ provider }` | `string \| null` | providers |
| `clear_cli_path` | `{ provider }` | `null` | providers |
| `get_provider_settings` | none | `ProviderSettings` | providers |
| `set_provider_settings` | `{ settings }` | `ProviderStatus[]` (after the release of 6.3 and a refresh). Refuses (`invalid`) a map that turns an opt-in on (issue #357, 6.3) | providers |
| `set_api_key_fallback` (issue #357) | `{ provider, on }` | `ProviderStatus[]` (after the release of 6.3 when `on` is false, and a refresh). `not_found` for an unknown provider | providers |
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
| `get_repo_trust` (#370) | `{ path }` | `RepoTrustInfo` | trust (20.5) |
| `set_repo_trust` (#370) | `{ path, trusted }` | `RepoTrustInfo` | trust (20.5) |

Each new command follows "Commands" of AGENTS.md: one line in `command_list.rs`, the area file, `src/core/commands.ts`. New areas `data.rs` and `notify.rs` add their two lines to `commands.rs`.

### 14.2 Events

`room://deleted` (new): the reducer removes the room, its members, messages and events, and leaves the room view when it shows that room. `providers://changed`: the new fields.

### 14.3 Component contracts

```ts
// src/features/settings/ — one file for each group; SettingsPage.tsx only mounts them.
type ProvidersGroupProps = {
  statuses: ProviderStatus[];
  settings: ProviderSettings;
  change: ProviderChangeState;   // issue 5.1: the change that runs and the last result of each provider (UiState.providerChange)
  settingsReadFailed: boolean;    // issue 5.1: the last read of `settings` failed; the key toggles wait
  onCheckAgain(): Promise<void>;
  onChooseCli(provider: string): Promise<void>;
  onClearCli(provider: string): Promise<void>;
  onSetApiKeyFallback(provider: string, on: boolean): Promise<void>;
  onDismissResult(provider: string): void;   // issue 5.1
};
type AgentDefaultsGroupProps = {   // the M3 group, plus roles
  defaults: AgentDefaults; providers: ProviderStatus[];
  loadModels(provider: string): Promise<ModelOptions>;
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
  onExport(roomId: string, format: ExportFormat): Promise<ExportReceipt | null>;   // after the warning of 8.2
};
// src/features/composer/
type ComposerProps = { /* M3 */ roomRunning: boolean };   // Urgent toggle rules of 7.1
// src/features/roomSettings/
type RoomActionsProps = { room: RoomSummary; members: MemberView[];   // 0.1b: the state and the worktree paths of 8.3
                          onExport(format: ExportFormat): Promise<ExportReceipt | null>;
                          onDelete(): Promise<void> };   // Delete only for a closed room
```

The UI holds no source of truth: each group reads the core after each save, and `providers://changed` replaces the statuses.

As built (issue 4.3, #329):

- `RoomActions` shows Export for each room state and Delete room for a closed room only. Each one asks in a modal dialog (`roomSettings/Modal.tsx`, used only by these two dialogs). The dialog renders in a portal on `document.body` and sets `inert` on each other child of the body while it is open, so no click, no Tab and no screen reader reaches the page (8.3 depends on it). A press on the dark layer does not move the focus. Focus that leaves the dialog in another way goes back into it. Tab and Shift+Tab go round in it. Escape closes it unless a call runs. The focus goes back to the button that opened it. A busy Cancel is `aria-disabled`, not `disabled`, so that it keeps the focus. Export shows `EXPORT_WARNING` and the format choice (Markdown first) before it calls `onExport`; `null` closes the dialog with no text; a receipt shows "The room was exported to <path>." Delete shows the text of 8.3, the worktree path of each member (also a removed one, each path one time), and the five items of the README list "The delete does not remove". The focus starts on Cancel. While the delete runs, the dialog stays open and busy, a second click does nothing, and Escape and Cancel do nothing. A change of the room state closes the question only when no call runs and no error shows; the result of a running delete stays in the dialog. An error of the core shows in the dialog, and the user can try again while the room is closed. Each path shows isolated (`<bdi dir="ltr">`) and through `visibleText` of the tray.
- The agent form shows `texts.presetHelp[preset]` and `texts.settingsNote` of the chosen provider, or of each provider (each text one time) before the choice. Full auto also shows the warning of the app (`FULL_AUTO_WARNING`), and no settings note. `agentForm/catalogTexts.test.tsx` reads `src-tauri/providers.json` and keeps the settings note of the Claude Code entry equal to the text of the AGENTS.md rule. The settings group "Defaults for new agents" does not use the deleted constants; issue 5.1 (#354) owns how it shows the texts of each provider.
- The role default fill: section 9. It runs at the change of the role to a role preset that has a default (not in Edit). A provider that is not usable is not chosen; the form says "The default provider of this role is not usable now. The form keeps its provider."
- The approvals tray gets the optional prop `providers: ProviderStatus[]` (App passes `state.providers`). A command request with no note of the driver shows `texts.approvalNote` of the provider of its agent. The built-in catalog has no such note today. Known limit: `members` knows only the agents of the shown room, so a request of another room gets no such note (a later fix: the request view carries the provider ID).
- `settingsOf` (`members/agentSettings.ts`) sends the role and the prompt as typed; a text of white space only goes as `""`. Add agent and the wizard still trim them. Known limit for a later core issue: the hub stores a role of white space only from another path, and `turn_input.rs` and the export check `is_empty()` where `card.rs` trims.

## 15. Testing plan

The M1 to M3 sets stay. New and changed sets:

| Test set | Where | What |
| --- | --- | --- |
| Catalog | `catalog/` | The built-in file parses; each factory has an entry and each entry a factory; each overlay rule of 5.3 (unknown key, unknown provider, a provider with no built-in fallback list, other schema, bad JSON: ignored with a reason; good file: applied); no text over the limit |
| Provider service | `cli_env/service.rs` | `source`, `version_tested`, the route procedure of 6.3 with stand-in CLIs (each branch, the opt-in off and on, `OtherCredential` refused also with the opt-in on, a keyed environment only for its provider, `Debug` shows no name and no value), `choose_cli_path` checks (a stand-in panel), `clear_cli_path` |
| Credential mapping | `drivers/claude/factory.rs` | `credential_from_status` for each row of `docs/drivers.md` "Claude Code: the signals": `api_key` with `ANTHROPIC_API_KEY` is `ApiKey`; `api_key_helper`, `oauth_token`, `third_party` and `api_key` with another source are `OtherCredential` |
| Drivers | `tests/claude_driver.rs`, `tests/codex_driver.rs` | Steer from fixtures: Claude 2.1.341 and Codex 0.177.4 recordings of L1 and L2; `InputsCancelled` at an interrupt; `NotSteerable` for each Codex error; the Codex stop branch that L2 shows; the route check on `ApiKey` for each `account` row of 6.4 (accepted and refused); signal 2 of each turn on each route |
| FakeDriver | `drivers/fake.rs` | Steps `SteerResult(Result)`, `TakeSteer` (the next `TurnCompleted` lists it), `HoldSteer` (the input gets its own turn), `CancelSteer`; a scripted route of `SessionReady`; a scripted credential state of `FakeProvider`. Issue 3.1 names the steer steps `FakeScript.steers: Vec<FakeSteer>` (with the default `FakeScript.steer`): `FakeSteer::Take`, `Hold { gate, steps }`, `Cancel` and `Fail(FakeSteerError)`. A steer with no running turn, in a turn of the CLI, or while a steer is held returns `NotSteerable`. An interrupt cancels each held input that did not start |
| Machine | `supervisor/machine/steer.rs`, `session.rs`, `context.rs` | One test for each row of 7.6 (with the order rule and the timer rows); the rows of #307 and #311; `ReleaseKeyRoute` and `release_gate` for each case of 6.3 (idle, running, a launch in flight with `SessionReady` on each route, a claim in flight, a queued compaction or handoff at the end of the turn, a held steer, the member state `held`, `error`, another provider, the route of the driver already `Subscription`); `RouteChanged` (also no event for `None` to `Subscription`, and none after a restart) |
| Supervisor with FakeDriver | `tests/supervisor_steer.rs`, `tests/supervisor_key_route.rs` | A steer into a running turn; a held steer; a held steer in a room that was paused during the turn (one more turn, then the hold); Stop turn and removal with a held steer; a steer refused at the end of the turn; no steer in a step, in `needs_approval` (it follows the answer), in a turn of the CLI, in a paused room. The key-route release: no turn starts on the old driver after `release_key_route` returned |
| Hub | `tests/hub_urgent.rs` | The urgent refusals of 7.4; `@all`; the claim takes only urgent deliveries; no revisions in the batch; one turn counted for a turn with steered inputs; `DeleteRoom` (a running room refused, the rows gone, `room://deleted`); the size limits |
| Turn input | `supervisor/turn_input.rs` | The exact steer text; the reference parser reads it |
| Export | `export/` | Each part of 8.1 in both formats, also the transcripts; no token hash, no session ID, no approval `input_json` (a test searches the output for each); the fence rule; an empty room; a room with a removed member; a room with more turns than one page |
| Notify | `notify/rules.rs` | Each trigger; no notice when focused; the 10 s merge; each toggle; no body or path in a notice; the name read; no notice for a deleted room |
| Log files | `logging/rotate.rs`, `logging.rs` | Rotation at the limit; 5 files at most; modes 0600 and 0700; the early buffer and its limit; `attach_file` after the claim only; a failed folder turns the layer off; the content of the capture test is also in the file |
| Property test | `tests/hub_property.rs` | New operations: an urgent post while a turn runs, a steer that the fake takes, holds or cancels, a stop with a held steer, a crash with a steered input. Each delivery ends `done` or `failed`; `seq` has no gap |
| UI | `src/**/*.test.ts(x)` | The provider name test (5.5); each settings group; the Urgent toggle rules; the steered row of the drawer; the export warning; `room://deleted`; Delete room only when closed |
| Scenario | `tests/m4_scenario.rs` | 15.1 |
| Live | `tests/live_m4.rs` | 15.2 |

### 15.1 The M4 scenario (FakeProvider)

The real core in a temporary directory, `FakeProvider` agents on the HTTP bus.

1. **Defaults.** Set agent defaults (preset Ask, a role default of `reviewer` with a model of the fake) and room defaults (depth cap 5). Create a room with the wizard input of the UI test helper: the new `reviewer` agent has Ask and the model; the room has depth cap 5. Change the defaults again: the existing agent and room do not change; the next new agent takes the new values (PRD 13 M4 "done when", part 2).
2. **Steer.** The fake starts a long turn of `impl`. The human posts an urgent message to `impl`: `ClaimUrgent`, `steer` with the steer text, the delivery `in_turn`, the transcript row `steered`; the fake takes it; the turn ends with both inputs `done` and the room counts one turn. Again with `HoldSteer`: a second turn starts with the input. Again with `HoldSteer`, and pause the room during the turn: the held turn runs, then the member is held. Again, then Stop turn: the fake cancels the steer; the delivery goes `pending` and starts the next turn.
3. **No steer in a step.** Compact `impl` and post an urgent message during the step: no `steer` call; the next turn takes it.
4. **Export.** Export the room with `export_room_to` in both formats: the files parse (JSON) or match the heading and fence rules (Markdown); the transcripts hold the turns of step 2 with the `steered` row; no token hash, no session ID, no approval input (PRD 13 M4 "done when", part 3).
5. **Delete.** A running room refuses the delete. Close the room and delete it: no row of the room is left in any table; the scratch folders of its members are gone; `room://deleted` came; a second room still runs.
6. **Notifications.** With a recording notifier and the window "not focused": an approval of the fake gives one notice with the room name and the agent name, and no body.
7. **The API-key route.** A `FakeProvider` whose credential check gives `ApiKey`, with the opt-in on: the member starts on `ApiKey`; `RouteChanged` and its notice come. Turn the opt-in off while a turn runs and a delivery waits: the turn ends; no turn starts on the old driver; the member shows the login error. Again with the opt-in off while a launch is in flight (the fake holds `SessionReady { route: ApiKey }` until the command returned): `DropDriver` before the first turn. Turn the opt-in on and give `Subscription`: "Check again" moves the member back, with `RouteChanged`. The fake driver has no start check of the route, so the scripted route of `SessionReady` decides.

### 15.2 The live test (`tests/live_m4.rs`)

Only with `AICHATROOMS_LIVE_TESTS=1`, one test at a time, the cheapest model of each provider, effort `low`, a hard cap of 8 real turns.

| Step | What | Real turns |
| --- | --- | --- |
| 1 | A room with one Claude and one Codex agent on Full auto, in a throwaway git folder. The first turns | 2 |
| 2 | Ask each agent to run `sleep 20` and then reply with the word `ALPHA`. Five seconds after `TurnStarted`, post an urgent message "Reply with BRAVO, not ALPHA". The turn of each agent ends with both inputs `done`, and the reply holds `BRAVO` (an agent can ignore it: #10 run 1; the test then records the miss and passes on the `done` inputs). This is the "done when" part "an urgent message works on both providers" (decision 9) | 2, or 3 when Claude holds the steer |
| 3 | Export the room in both formats to the output folder; the transcripts hold the steered rows | 0 |
| 4 | Record fixtures of each new output kind (13.3) | 0 |

About 4 to 6 real turns. The test prints its count, checks that no process it started is left, and that the settings files of the CLIs did not change.

### 15.3 Live checks and owner steps

The owner approved the plan (decision 10). Each owner step still needs the owner at that time: the orchestrator asks before each one. Results go into `docs/drivers.md`, section "M4 live checks", after the scrub of 11.2. L1, L2 and L5 run with `tests/live_m4_checks.rs` through the drivers plus a raw write where a driver lacks the call (the M3 pattern of `live_m3_checks`), in throwaway git folders. L1 and L2 use the subscription login.

| # | Wave, issue | Check | Why | Real turns | Owner step |
| --- | --- | --- | --- | --- | --- |
| F0 | 0, issue 0.4 | The double-click of the spike bundle (11.2) | #33 early | 0 | **Yes**, about 5 minutes |
| L1 | 0, issue 0.2 | Claude 2.1.341: a steer at a tool boundary of a `sleep` turn; a second steer in the same turn; a steer into a text-only turn (held as the next turn: `started`, new `system/init`, `user_message_uuids`); an interrupt with a held steer (`cancelled`). A steer during a turn of the CLI is left out: M4 does not do it (7.2) | 7.3 rows on the current version | 3 | No |
| L2 | 0, issue 0.2 | Codex 0.177.4: `turn/steer` with `clientUserMessageId` (does the `userMessage` item carry it?); two steers in one turn; a steer, then `turn/interrupt` before the step ends (is the text in `thread/read` of the thread? does the next turn see it? this picks the branch of 7.3); `activeTurnNotSteerable` with a steer during `thread/compact/start` (one compaction step) | 7.3 rows; the match rule; the cancel rule | 3 and 1 compaction step | No |
| F1 | 3, issue 3.3 | The first draft release from Finder (11.2) | #33, Gatekeeper | 0 | **Yes**, about 10 minutes |
| L5 | 3, issue 3.2 (a merge condition) | The API-key route with the owner's own key: one turn of each CLI with the opt-in on and the subscription login hidden (`CLAUDE_CONFIG_DIR` and `CODEX_HOME` set to new empty folders). Claude: the owner exports `ANTHROPIC_API_KEY` in the shell of that one run. Codex: the owner runs `codex login --with-api-key` with `CODEX_HOME` set to the throwaway folder. Record signal 1, signal 2 of the turn, the `rate_limit_event` and the result. Then the opt-in off: the start fails with the login error and spends nothing. Then, for Codex, with the same shared process: the owner runs `codex login` (the subscription) in the throwaway `CODEX_HOME`, and the test calls `account/read` again in the running process: does it show the new login? (6.3, "The login comes back"; no turn; optional: the app does not depend on the answer) The test never prints, logs or writes the key or any environment value; the throwaway folders are deleted after the run | 6.3 (a turn on a key is not tested) | 2, paid by the owner's key, not the subscription | **Yes**, the owner's key and money |
| L3 | 6, issue 6.1 | The release candidate as a DMG that the owner downloads from the draft release (quarantine). Double-click in Finder. Check: the first start with Gatekeeper; the Providers group shows path, source, version, login state and route of each CLI; "Send a test notification" (the permission prompt and the notice); a room with one agent of each CLI, one turn each; an approval notice with the window in the back (Claude on Ask, one file write); one export. The owner sends the log lines "a provider is checked" (scrubbed before a commit, 11.2) | PRD 13 M4 "done when" parts 1 and 3; the notification part of decision 9; #33 | 2 | **Yes** |
| L4 | 6, issue 6.1 | The same app, a room whose repository is in the Documents folder: the folder prompt of macOS, its text, who it names, and that the turn completes after Allow | PRD 5 (f), `docs/drivers.md` #33 "Not tested" | 1 | **Yes** |

Total on the subscription: L1 to L4 about 9 real turns and 1 compaction step, with the live test 15.2 about 4 to 6: **about 13 to 15 real turns**, as the owner approved. L5 adds 2 turns on the owner's API key. F0 and F1 spend no turn. A Developer ID check (L6 of the first draft) is after v1 (decision 2).

### 15.4 The M4 "done when" (PRD 13, with decision 9) and how it is proven

| Part | Proof |
| --- | --- |
| The installed app, started from Finder, shows the path, the version, the login status and the route of each CLI | L3 (owner step), with the log lines; F1 before it |
| A default that the user changes in the settings applies to the next new agent | Scenario step 1, and the UI tests of the settings group and of the agent form |
| A room exports as Markdown and as JSON | Scenario step 4, live step 3, and one export in L3 |
| An urgent message works on both providers (decision 9) | Live step 2 (a Claude agent and a Codex agent) |
| An approval notification arrives (decision 9) | L3 (the window in the back); scenario step 6 with the fake |

## 16. Changes to M1 to M3 contracts

| Earlier contract | Change |
| --- | --- |
| design 2.2 `ProviderDescriptor` | The data fields move to the catalog; `key_variables` is new (5, 6.3) |
| design 2.2 `DriverContext` | `route` (6.3). The supervisor fills `env` and `route` from `ReadyProvider`, not from `ProviderService::env()` (6.3) |
| design 2.2 `DriverEvent`, `DriverError` | `InputsCancelled`, `NotSteerable` (7.2) |
| design 2.2 table "M1 scope of the trait"; design-m3 15 "`steer` stays `Unsupported`" | `steer` is implemented in both drivers; `Capabilities.steer: true` (7.2) |
| design-m2 6.6 `AgentDriver::list_models`, the model cache of the supervisor, the command `list_models` | `ModelList` from the driver to the supervisor; `ModelOptions` to the UI (5.4) |
| design 6 `ProviderService::ready` "only Subscription" (the M1 interim rule) | The route procedure of 6.3. `ReadyProvider` gets `env` and `route` |
| design 6 `CredentialState`; `credential_from_status` of Claude | `OtherCredential` is new. `ApiKey` only for `ANTHROPIC_API_KEY` (6.3) |
| design 5.4 the Claude init check (`InitInfo.route_signal_ok`) | `InitInfo` gives `api_key_source` and `served_by_anthropic`; the driver compares them with the route (6.4) |
| design 4.2 the machine | `steer.rs` hook files; `Urgent`, `UrgentClaimed`, `Steered`, `ReleaseKeyRoute`; `ClaimUrgent`, `Steer`, `DropHandoffNote`; the hook points of 7.6 (7.6, 6.3, 13.1) |
| design 4.2 `MemberCommand` | `Urgent`, `ReleaseKeyRoute { provider, reply }` (7.6) |
| design-m2 the hub link | `urgent` (7.4). No `forget_room` on the link: the hub never waits for the supervisor (8.3) |
| design-m2 `SupervisorHandle`, `SupervisorError` | `forget_room(room, members)` and `release_key_route(provider)`, both async with an answer and a waiter in the manager (6.3, 8.3); `SupervisorError::Timeout(usize)` |
| design 2.2 `LaunchConfig`, `ProviderDescriptor` | `LaunchConfig.repo_trust` and `ProviderDescriptor.project_files` (#370, 20.5). |
| design-m3 decision 10 (the Claude settings files apply; no `--setting-sources`) | The project and local files apply only to a repository that the user trusts; otherwise `--setting-sources user` (#370, 20.3). The user settings still apply. |
| design-m3 decision 11, #194, #368 (the Codex working directory is `trusted` on each preset) | Only for a repository that the user trusts; otherwise `untrusted` for each folder of the lookup (#370, 20.3). |
| design 4.2 `MachineSetup` | `last_route` (6.3) |
| The hub `After` (`hub/actor.rs`, M1) | `urgents: Vec<MemberId>`: `post` fills it from the stored urgent message, and `apply` calls `SupervisorLink::urgent` after the wakes (7.4) |
| design 6 the factories (`claude::factory::new_factory()`, `codex::factory::new_factory()` and their `_with` forms for tests) | Take a `ProviderEntry`; `state::start` loads the catalog first (5.4) |
| design 3.1 `TurnEventKind`; design-m2 3.1 `RoomEventKind` | `Steered`; `RouteChanged` (3.3) |
| design-m3 3.2 `AgentDefaults` | `roles` (3.1) |
| design-m3 3.5 `ProviderStatus`, `CapabilityView` | The new fields (3.2) |
| design-m3 6.4 Start fresh order | `DropHandoffNote` at each Start fresh, before `EndSession`; the text gives the order of the code (13.1) |
| design-m3 15 `ready_owed` | One slot for each session row (13.1) |
| design-m3 13.5 the agent form | Texts from `ProviderStatus.texts` (5.5); the role default fill (9) |
| `logging.rs` "Rotating log files … are not set up yet" | Section 12, with `attach_file` |
| design-m2 9 `WorktreeError`; the command error kinds | `UnsafeGitLink { path, reason }` and `ChangesNotKnown`, kind `invalid` (12.1) |
| design-m2 3.5 `WorktreeStatus.dirty` | `None` also when the worktree exists and only files with a content filter differ: not known (12.1) |
| design-m2 3.5 `WorktreeStatus` | `unconverted_filters: Vec<String>`: the filters of the repository configuration that a file of the worktree uses; the app ran none of them (12.1) |
| design 2.2 `drivers::ErrorKind`; design 3.1 `MemberErrorKind` | #371: `ErrorKind::ApiKeyRefused` and `MemberErrorKind::ApiKeyRefused` (`api_key_refused`). On the API-key route the driver gives it for a key that the provider refused (HTTP 401) and for an account with no credit; it fills the text. The machine stops the member as for `LoginNeeded`. `ErrorKind::is_credential()` covers both (6.3, "As built") |

**Adjustments of the contracts issue 1.3 (#320).** The issue found these gaps and closed them in the code and in this document:

- **The gate launches the new driver.** After `DropDriver` in `idle` or `held` the machine starts no driver by itself, so `release_gate` gives `SetStatus(starting)`, `DropDriver` and the launch of the same session (`Resume`, or `Start` for a `new_session` that never ran a turn) in one step. The 6.3 text "the next claim resumes" changes to this. A rate-limited hold stays over the launch, as for a reload (#248). An automatic restart that the release interrupts stays an automatic restart.
- **The gate in `error`** only clears the flag. No turn and no step starts in `error`; `advance` drops the driver at the first moment with no call, and each way out of `error` (Retry, Start fresh) launches a new driver with a new `ready()`.
- **The known route of the flag.** During a launch: `Launch.ready` (the `SessionReady` of that launch). A launch call whose progress the machine dropped (an error): not known, so the flag goes up. A complete launch: `Machine.route`, the route of the last `SessionReady`. The flag stays over a launch that is not the gate's own (for example an exit and its restart): the `SessionReady` of that launch clears it on `Subscription`, and the gate drops it on `ApiKey`.
- **"Steer held".** The gate sees a member with no turn, no turn of the CLI and no call. In the M3 code a held steer has no open turn, so the gate drops the driver there. Issue 3.1 (row 15a) gives the `FinishInputs` of the held input before that (6.3) and makes "can steer" false with the flag: `SessionPart::release_owed()` is the reader for `steer.rs`.
- **`RouteChanged` and the stored route** (review of PR #341, P1-2, P3-2, P3-3). The event comes with a `SetStatus` of the new route (6.3), and the recovery at the start of the app keeps the stored route (one glue change in `store/hub.rs`: before it, each restart of the app gave the event again). The two events of a release during a launch stay; the owner may change that. `sessions.route` is the route at the open of the row, not the current route (6.3).
- **#311.** `DropHandoffNote` comes at each Start fresh, not only with no open row, and the `Start` does not wait for it (13.1). No resend during the write of a handoff note (13.1, P3-1). `drop_handoff_note` uses the rule of `start_facts` (4.2). The Start fresh row of design-m3 6.4 now gives the order of the code: `DropHandoffNote`, `EndSession`, `SetStatus(starting)`, `DropDriver` (from `launch`), `Start`. A `DropDriver` comes first only from the result of a call that the Start fresh waited for, not "`DropDriver` first" as 13.1 said.
- **#307.** The hook `context::on_step_turn_started` and its call in `on_turn_started` (7.6). The P3 case of 13.2 stays as a line in `docs/drivers.md`, and the model of PR #305 keeps its avoidance of a turn of the CLI before the first turn of a resumed session that is not ready.
- **`ready_owed`** of the actor is a set of vendor IDs: one owed mark for each session row (design-m3 15, P2-6).
- **The model of PR #305** sets `last_route` from the route of the last `SetStatus` at each crash, gives `SessionReady` on `ApiKey` for some launches, checks `RouteChanged` (also no repeat of the last event over each crash, and the stored route at each crash: P2-1 of the review of PR #341), checks the money rule (no `PromptFirstTurn`, `Prompt`, `Compact`, `PromptHandoff`, `Apply` or `Steer` after `ReleaseKeyRoute` on a driver that can be on the key, until that driver is gone), checks #311 (no first turn `Handoff` after a Start fresh whose session writes succeeded, until a new handoff wrote a note), and gives a turn of the CLI during a step (no work starts while it runs). The termination property gives `SessionReady` on `ApiKey` with the M4 inputs.

**Adjustments of the contracts issue 0.1b (#314).** The issue found these gaps and closed them in the code and in this document:

- **`Effect::Steer(InputId, TurnBatch)`**, not `Steer(InputId, String)`. The machine has no I/O and no random source, and the marker of design 4.2 is random (`TurnMarker::random`). So the actor renders the text, as for `Prompt`, and keeps the copy with no marker for the transcript row and for `turns.input` of a held steer (`actor::steer::stored_input`). Row 7 of 7.6 says so.
- **`Effect::SteerTranscript { turn, input }`** is new: the `steered` row of 7.7 (row 10). The actor keeps the text, so the machine names only the turn and the input. A failure only logs, as for `Transcript`.
- **The hook table of 7.6** gives the signature of each hook and its return value: `on_turn_completed` returns `SteerTurnEnd { finish, held, returned }` (`returned`: issue 3.1, rows 16 and 21); `on_turn_started` and `on_timer` return `true` when they took the input; `release_gate` returns `true` when it gave `DropDriver`. New hooks: `steer::on_turn_aborted` (rows 13 and 19: the hook returns the steered inputs with no attempt and no turn ID itself; `abort_turn` and `end_open_work` call it), `session::on_effect_failed` (a failed `DropHandoffNote`), and `actor::steer::stored_input` (row 16). The failures of `ClaimUrgent` and `Steer` reach `steer::on_input` as `Input::EffectFailed`.
- **`release_gate` in the `Claimed` arm** runs only for a non-empty batch of the open claim. When it gives `DropDriver`, the glue returns the batch with no attempt (6.3, "A `Claimed` batch that arrives after the flag"). For a launch it runs in `try_ready` (see "Review of PR #338" below), after `on_session_ready`, so that a `Subscription` route clears `release_owed` first.
- **The release fan-out** (6.3): one task of the `JoinSet` of the manager waits for the answers, with `Limits::start`. The answer of an actor that ends is the drop of its reply: the queued command drops with the inbox of the actor (or a forward task refuses it). So `on_task_end` does not count answers. At the limit the log names each member that did not answer. An actor answers `ReleaseKeyRoute` at once when the provider is another one, and also in its stop loop and in the loop after a load error.
- **`forget_room`** (8.3) keeps one `ForgetWaiter` for each call and an `AbortHandle` for each task of a member (`Actor`, `Cleanup`, `EndSession`, `Forward`). While a waiter exists, the end of a task of its members starts no new task for them: no end of a session row, no cleanup, no pending start, no restart. The commands that wait in a forward queue of these members get `UnknownMember`. The waiter clears their `crashed` and `stopping` entries when it answers.
- **`MachineSetup.last_route`** is the first value of `Machine.route`. The property test model of PR #305 sets it to `None`; issue 1.3 changes that model.
- **`SupervisorError::Timeout(usize)`** maps to the command error kind `unavailable` (`error.rs`).
- **The store keys of 4.3** are read with the lenient rule: a missing key or a value that does not parse gives the `Default`, and the warning names the key, the line and the column only. `settings.agent_defaults` (M3) keeps its rule (`Corrupt`).
- **The commands of 14.1.** `get_room_defaults`, `set_room_defaults` (the ranges of `hub::validate::validate_settings`; the error kind `invalid`), `get_provider_settings`, `get_notification_settings` and `set_notification_settings` are built. `choose_cli_path`, `clear_cli_path`, `set_provider_settings` (issue 3.2), `send_test_notification` (issue 4.2), `get_data_info`, `reveal_data_dir`, `export_room` and `delete_room` (issue 4.1) return `NotImplemented` (the error kind `internal`).
- **`RoomEventKind::RouteChanged`** names a member. The hub (`event_member` in `hub/members.rs`) and the actor (`own_event`) know it, so the event reaches the member as the M3 member events.
- **`tests/architecture.rs`**: `catalog` is in the provider-free list. `notify` is in the provider-free list (0.1b makes the module); `export` is checked when its folder exists (issue 4.1 moves it to the list). A new check permits a `DELETE` of a supervisor table only in `store/supervisor.rs` and in `delete_room` of `store/hub.rs` (4.2).
- **Review of PR #338.** `release_gate` runs in `try_ready` (the launch is complete only there, in each order of `SessionReady` and the result of the call), not in the `SessionReady` arm. `MachineSetup.start_limit` (= `Limits::start`) gives the time limit of "steer held" to `steer.rs`; `steer_held` is a `bool`, and the limit is `WakeAt { at: None, after: start_limit }`. In the path "the `TurnCompleted` does not list its input", the steered inputs that the turn listed finish `done` in their own `FinishInputs` with no turn ID (so the hub counts the turn one time); the input of the turn returns with a counted attempt as in M1. `Hub.test_urgent` (test only) makes `post` store each message as urgent, so that a test proves the fill of `After.urgents` through the real `post` until issue 2.1 stores urgent posts. `session.rs` has a test-only knob `test_gate` that proves the places of the gate. The termination property and the model of PR #305 give the M4 inputs and answer the M4 effects (no urgent delivery, each steer refused). `Core::data_dir()`, `Core::notices()`, `CoreParts::{with_data_dir, with_notices}` and the module `notify/mod.rs` with `Notices`, `NoNotices` and `NotifyError` are new (8.3, 10.1). `RoomActionsProps` has `room` and `members` (14.3); the stub `RoomActions.tsx` renders nothing until issue 4.3, and `RoomView` mounts it for each room state. `get_room_defaults` gives the default for a stored value out of its range.
- **`tests/m1_scenario.rs`**: the lists `STUBS_M4_320`, `STUBS_M4_321`, `STUBS_M4_324` (empty: the steer hooks keep the M3 behaviour and return no `NotImplemented`), `STUBS_M4_325`, `STUBS_M4_327` and `STUBS_M4_328`. A test fails when a listed file has no stub left, so that the issue empties its list.

**Adjustments of the contracts issue 0.1a (#313).** The issue found these gaps and closed them in the code and in this document:

- **`NotificationSettings`** has `serde(default)` on the struct, not `serde(default = "yes")` on one field: the doc comment says that each missing field reads with its default (3.1).
- **`RoomDeleted`** is a type of `model/view.rs` (3.2), so that 0.1b adds no type to `model/`.
- **`AgentDefaults`** is no longer `Copy` (it has a map). `PermissionPreset` derives `Ord`, for the key of `ProviderTexts.preset_help`.
- **The catalog API** (5.2): `CatalogError { Parse, Invalid }`, `Error::Catalog(#[from] CatalogError)` (the command kind `startup`), `builtin_entry`, `Catalog::{ids, from_entries, with_entry}`, `Default`. A fallback model with no `displayName` shows its `id`.
- **How the catalog reaches `ProviderService`** (5.4): the field `ProviderOptions.catalog` and `with_catalog`. `for_fake_providers` gives `cli_env::test_catalog`, so the M1 to M3 tests keep their calls. `ProviderService::catalog()` gives it to later issues. `state::app_factories(&catalog)` makes the factories of the build; the catalog test uses it.
- **The factories** (5.4): `codex::factory::PROVIDER_ID` is new. The Claude constant `LOGIN_COMMAND` is gone. The Codex constant `LOGIN_COMMAND` stays for the texts of the Codex driver, and a test proves that it is the login command of the catalog.
- **`TESTED_VERSIONS`** is a `LazyLock` of the test module of each parser that reads the catalog entry. The fixture rule of AGENTS.md ("Tests") holds.
- **The fields of `ProviderStatus` that 0.1a adds** (`source`, `version_tested`, `route`, `api_key_fallback`, `texts`, `catalog_note`) keep their defaults (`None`, `false`, empty). Issue 1.1 fills `source`, `version_tested`, `texts` and `catalog_note`; issue 3.2 fills `route` and `api_key_fallback`.
- **`ReadyProvider`** (6.3): `ProviderService::ready` gives `env` = the shared stripped environment and `route` = `Subscription`. A unit test hook `ProviderService::override_ready_env` (`cfg(test)`) makes `ready` give another environment, so that the tests of the three places (`LaunchJob::prepare`, `read_models`, `OpenDriver::new`) prove that each one takes `ready.env` and `ready.route`.
- **The `FakeProvider` knobs** (15): `FakeProvider::entry()` (the catalog entry of a fake), `FakeControl::script_credential_states(states)` (one state for each credential check, then the state of `set_credential_state`), `credential_envs()`, `set_ready_route(Option<Route>)` (the route of each `SessionReady`; the fake has no route check), and `creates(member)` (the environment and the route of each `DriverContext`).
- **The new enum values in M3 code.** The machine logs `DriverEvent::InputsCancelled` and does nothing else until issue 3.1; the actor writes no transcript row for it; the Codex queue keeps it (it is never dropped). `DriverError::NotSteerable` of a launch is a member error `Other` (a launch never steers).
- **The UI.** `providerText.ts` has a stub text for `other_credential` until issue 4.3. The agent form reads `ModelOptions.models`; the note of `fromFallback` comes with issue 4.3. The props `listModels` of the wizard and the room view carry `ModelOptions`.

## 17. PRD changes proposed

Issue 0.3 (wave 0) makes these changes, with the decisions of section 18. AGENTS.md and epic #30 change in the same issue.

| # | PRD | Problem | Change |
| --- | --- | --- | --- |
| 1 | 6.3 (last two points), 13 M4 | `providers.json` is "editable" and holds "default arguments". A user-editable argument list can add `--bare`, drop `--strict-mcp-config`, or select plan mode: each is a hard rule of PRD 6.2 and 12. | `providers.json` is a built-in catalog of data (names, login commands, tested versions, fallback models, help texts). A user file in the data directory may set only the Claude fallback model list (decision 4). Flags and route variables stay in driver code. The executable path is the CLI path setting of 5 (b). |
| 2 | 11.8 Providers | The Test button "runs a trivial headless prompt": it spends a turn of the subscription and needs a session with a bus. The no-turn check already gives the login state and the route (5 (d)). | "Check again" runs the no-turn check, with no limit on the clicks; each run has the time limits of the checks (decision 3). A Test with a real turn is after v1. |
| 3 | 13 (M1 row and M4 row), 5 (c) to (e) | The M1 row moves the API-key fallback to M4; the M4 row does not list it. The automatic fallback of 5 (e) can move agents to a key without notice when the subscription login expires: the risk that D3 names as the reason to strip keys. 5 (c) names three Claude key variables, but two of them cannot be proven at each turn. | Add the API-key route to the M4 row. It needs an opt-in for each provider in the settings, off by default (decision 1). Claude Code: only `ANTHROPIC_API_KEY`; `ANTHROPIC_AUTH_TOKEN` and `CLAUDE_CODE_OAUTH_TOKEN` are not supported in v1 (6.3). When the opt-in goes off, or the login comes back, each member on the key moves at the end of its turn (6.3). A notice tells the user when a member moves to the key. The owner's rule of 2026-12-03 (`docs/drivers.md`, "Credential states": an automatic key) changes to the opt-in. |
| 4 | 7.1 `urgent`, F4, 11.3 | No rule for an urgent message with no recipient (it needs routing), of kind `fyi` (no delivery), in a paused room, to `@all`, to an agent that waits for an approval, is in a compaction, or runs a turn that its CLI started. No rule for a held steer (Claude) and the guardrails. | Sections 7.1, 7.4, 7.6, 7.8 (decision 8). |
| 5 | 6.1 (`steer`), 7.4, 7.5, 10, 11.5 | "A stop returns steered deliveries that did not start to pending": "started" is not defined for Codex. F4 "Both drivers support it": a Codex compaction turn does not accept a steer (schema). 6.1 lacks `InputsCancelled` and `NotSteerable`. 7.5 does not say that a steer counts no turn. 10 lacks the `turn_events.type` value `steered` and the room event `route_changed`. 11.5 has no "Urgent message" row in the drawer. | Define "started" for each driver (7.2): Claude, the `command_lifecycle` `started` line of the input; Codex, the `userMessage` item of the steer, which means that the thread holds the text (on codex-cli 0.177.4 it comes milliseconds after the accept, #315). Add the compaction rule, the two driver values, the steer exemption of 7.4, the two type values, the drawer row (7.7). Record that the steer of the current CLI versions is tested by L1 and L2 (#315). |
| 6 | 13 M4 "done when" (proposed) | It tests neither steer nor notifications, the two user-visible features of M4 that need a real CLI or a real OS. | Add (decision 9): "An urgent message works on both providers: it reaches the running turn of a Claude agent and of a Codex agent. An approval notification arrives while the app is in the back." |
| 7 | 12 "Data at rest" | "Delete room removes all its rows": no milestone builds it. | M4 builds it for a closed room; the worktrees stay on disk, as for a removed agent (8.7) (decision 7). |
| 8 | 11.8 Providers | The group lacks the CLI path setting of 5 (b), the source of the path, the untested-version warning of 14, and the API-key opt-in. | Add them (section 9). |
| 9 | 11.8 Notifications, 7.5 Quiet room | No default for each kind, no content rule, no rule for a focused window. | Section 10 (decision 6), and the API-key notice. |
| 10 | 12 Logs | "Rotating log files" with no place and no limit. | `<data dir>/logs/`, 10 MiB a file, 5 files, modes 0700 and 0600 (section 12). At `RUST_LOG=debug` the file holds bodies and tool inputs. |
| 11 | 11.8 Data, 12 "Data at rest" | "Export room as Markdown or JSON" with no content rule. | Section 8.1 (decision 5): the timeline and the full transcripts; never a token, a hash, a session ID, an approval input or an output of the "never log" list. The export shows the warning of 8.2: a transcript can hold secrets. |
| 12 | 2 (state of #33), 5 (f), 14 (Finder risk) | "One owner step stays open on #33"; "Not tested: a double-click in Finder, a Developer ID signature". | After F0, F1, L3 and L4: record the result and close the step. A Developer ID signature stays not tested; it is after v1 (decision 2). |
| 13 | 5 "Suggested crates and layout" | The layout lists `worktree.rs` and lacks the M4 modules. | `worktree/`, `catalog/`, `notify/`, `export/`. |
| 14 | 6.3 | "`providers.json` also holds each provider's executable name": the CLI path setting is the user's way to choose the CLI. | The catalog holds the executable name; the user sets a full path in Settings (item 1). |
| 15 | Epic #30 | The epic lists the ACP driver, Gemini CLI, external members, the stdio proxy `agentrooms bus-proxy`, and a "done when" with Gemini. The owner removed each one on 2026-12-03. | Replace the scope with section 1 and the "done when" with PRD 13 M4 (with item 6). |
| 16 | AGENTS.md "Current state", "Rules the code must keep" | Says that M3 is in progress. `MACHINE_PROPERTY_CASES` is not named. The API-key rule says "An API key is the fallback only when a provider has no subscription login". | M3 is complete (the "done when" passed on 12 December 2026, `docs/drivers.md`). M4 design. The variable and the M4 rules of section 2 and 6.5. The API-key rule: "An API key is used only when the user turned on 'Use my API key' for that provider, and only when the provider has no subscription login. When the user turns it off, no new turn runs on the key." |
| 17 | 2, D4 or 13 | No rule on updates. | Only if the owner decides decision 11: record "v1 has no update notice and no updater" or the chosen option (section 11.4). |

## 18. Decisions (owner, 2026-12-13/14)

The owner answered the decisions of the first draft of this section (PR #312) on 13 and 14 December 2026. The numbers here are the numbers of that draft; the owner's message used other numbers, and this record maps them by topic. The body of this document follows each decision. Decision 11 is new and open.

| # | Topic | Decision of the owner | Effect on this document |
| --- | --- | --- | --- |
| 0 | Size of M4 | **The full M4**: all items and all issue drafts. More than half of a weekly budget is acceptable. | Section 1; section 19 has 20 issues (0.1 is two PRs) and the owner steps. |
| 1 | The API-key route | **It stays in M4: an opt-in for each provider, off by default** (option (b) of the draft). The owner's earlier rule (2026-12-03, `docs/drivers.md`, "Credential states": the key is used automatically) changes to this opt-in. | Section 6.3: `ANTHROPIC_API_KEY` only for Claude Code; the release at the end of a turn when the opt-in goes off or the login comes back; the per-turn rule; the `RouteChanged` notice. L5 on the owner's own key is a merge condition of issue 3.2 (decision 10). |
| 2 | Signing | **Ad-hoc signing now. Developer ID and notarization after v1.** | Section 11.1. L6 of the draft is gone. |
| 3 | "Check again" in Providers | **Free**: no limit beyond a bounded run. | Section 6.2. |
| 4 | `providers.json` | **Built in.** A user file exists only for the Claude fallback model list (option (b)). | Section 5.3. |
| 5 | Export content | **Full transcripts**, not only the timeline. A plain warning in the export UI and in the docs: a transcript can hold secrets. | Section 8.1, 8.2. |
| 6 | Notifications | **As recommended**: approval, error and guardrail on, quiet off; the text holds only the room name, the agent name and the kind; no notice while the window is in front. | Section 10. This document adds one kind with its toggle (on): "an agent now uses your API key" (6.3, P2 of the review). |
| 7 | Delete room | **For closed rooms only. The worktrees stay on disk.** | Section 8.3. |
| 8 | Urgent message rules | **As recommended**, plus the two cases that the review found: a turn that the CLI started by itself gets no steer (the urgent message goes in the next turn), and a held steer on Claude Code has rules for a pause, a limit, Stop turn and the removal of the member. | Sections 7.1, 7.2, 7.6 (rows 3, 15 to 20), 7.8. |
| 9 | "Done when" of M4 | **Add**: an urgent message works on both providers, and an approval notification arrives. | Section 15.4; PRD change item 6. |
| 10 | Live runs | **Approved in principle**: about 13 to 15 subscription turns plus the owner steps. Each owner step needs the owner at that time. L5 uses the owner's own API key; the app never stores or logs it. | Section 15.3. |
| 11 | Update notices | **Decided on 28 December 2026: (B), an updater in the app, for `v0.2.0`** (issue #485, `docs/design-updater.md`). Before that: open, in v1 or after v1? | (Replaced by the decision of 28 December 2026 and `docs/design-updater.md`.) The earlier working rule: **after v1**, then an in-app update with `tauri-plugin-updater` together with the Developer ID signature. No M4 issue depends on it. If the owner wants a plain "new version" notice in v1, it is one optional S issue in wave 4. |

Points that the owner did not answer, where this document keeps its recommendation:

- Apple silicon only for v1 (section 11.1).
- A change of the moderator in a running room and a wider "Always allow" rule (moved to M4 by design-m3) are after v1 (section 1).
- **Open, working rule (the owner may change it):** a held steer may run one counted turn past a pause or a limit (section 7.6, rows 15 to 20). The exception is the API-key release: with `release_owed` the held input goes back to `pending` and never runs on the key (row 15a). The owner's decision 8 asked for rules for these cases; this is the rule.
- The two #293 items of design-m3 (8.2 threshold after Resume, 10.1 batch values) close, unless the owner objects (section 13.3).

## 19. Wave plan

At most 3 coding issues run at the same time. Within a wave no two issues own the same file, with two exceptions: `tests/m1_scenario.rs` (each issue edits only its own `STUBS_M4_<issue>` line, as in M3) and `docs/design-m4.md` (each issue may change the contract that it builds, in the same PR, section 16). Issues 0.1a and 0.1b own parts of the same files, but they run one after the other, never at the same time. `docs/design-m4-issues.md` has the draft of each issue. Sizes: S, M, L. **High risk** issues get the stronger reviewer. An owner step is not a coding issue.

| Wave | Issue | Title | Size | Depends on | Risk | Live / owner |
| --- | --- | --- | --- | --- | --- | --- |
| 0 | 0.1a | Contracts A: model types and bindings, catalog, driver trait and descriptor, `ReadyProvider` into `DriverContext`, `ModelList` path, factories in `state::start`, plugins | M | the decisions (done) | **high** | no |
| 0 | 0.1b | Contracts B: hub commands and `After.urgents`, steer and session hooks, `MemberCommand`, `MachineSetup.last_route`, `forget_room`, the release fan-out, store stubs and settings keys, the other commands, events, `src/core`, `src/state`, the settings split, the test lists | L | 0.1a merged | **high** | no |
| 0 | 0.2 | Live checks L1, L2 (steer); the F0 bundle and its record | M | owner approval | | **yes**, 6 turns |
| 0 | 0.3 | PRD, AGENTS.md and epic changes; #293 sort | S | the decisions | | no |
| 0 | 0.4 | Owner step F0: the Finder double-click of the spike bundle (#33) | — | the bundle of 0.2 | | **owner**, no turn |
| 1 | 1.1 | Provider catalog: `providers.json`, user file, texts, version check | M | 0.1a, 0.1b | | no |
| 1 | 1.2 | Rotating log files (closes #231) | M | 0.1a, 0.1b | | no |
| 1 | 1.3 | Supervisor: #307, #311, the key-route release and `RouteChanged` (closes #307, #311) | M | 0.1a, 0.1b | **high** | no |
| 2 | 2.1 | Hub and store: urgent posts and claims, delete room, size limits | M | wave 0 | | no |
| 2 | 2.2 | Claude driver: steer, the route check, the fallback models | M | wave 0 | **high** | no |
| 2 | 2.3 | Codex driver: steer and the route check | M | wave 0 | **high** | no |
| 3 | 3.1 | Supervisor: steer | L | 2.1, 2.2, 2.3, 1.3 | **high** | no |
| 3 | 3.2 | Provider detection and the API-key route (`cli_env`) | M | 1.1, 1.3, 2.2, 2.3 | **high** (money) | **owner**: L5 with the owner's key, 2 turns, a merge condition |
| 3 | 3.3 | Release build, workflow, README install; owner step F1 | M | 1.2 | | **owner**: F1, no turn |
| 4 | 4.1 | Export (full transcripts) and the data commands, delete room command | M | 2.1 | | no |
| 4 | 4.2 | Notifications | M | wave 0, 1.3 | | no |
| 4 | 4.3 | UI: Urgent toggle, transcript row, catalog texts, role default fill, room actions, #293 UI items | M | 3.1, 1.1 | | no |
| 5 | 5.1 | UI: the settings groups and the room defaults of the wizard | L | 3.2, 4.1, 4.2 | | no |
| 5 | 5.2 | M4 scenario test and property test | M | 3.1, 3.2, 4.1, 4.2 | | no |
| 6 | 6.1 | Live test of M4 and the Finder runs L3, L4 (closes #33) | M | all, the release draft of 3.3 | | **yes**, about 6 turns + owner steps L3, L4 (3 turns) |
| 6 | 6.2 | PRD 12 review before the release | S | all | | no |

Wave 0 runs in two steps: 0.1a, 0.2 and 0.3 at the same time (0.4 when its bundle exists); then 0.1b after 0.1a merged, next to the rest of 0.2 and 0.3. Wave 1 starts when both 0.1a and 0.1b merged.

Why this order: the contracts are two PRs, because one PR with five "for real" parts in high-risk files cannot get a good review (review round 2, P2-8). The #307, #311 fixes need only wave 0, so they come in wave 1, apart from the steer. The log files come in wave 1, so the release build (it needs the ready line in the log file) and its Finder run F1 come in wave 3, three waves before the end. The drivers come in wave 2, after the live checks of wave 0 and before the steer of the supervisor. The route of `cli_env` comes after the driver route checks, because L5 needs both.

File ownership check (each wave; the full lists are in the drafts):

- Wave 0, step 1: 0.1a owns `Cargo.toml`, `Cargo.lock`, `lib.rs` (the plugins), `providers.json`, `catalog/**`, `model/**`, `src/bindings/**`, `drivers/**` (named parts), `cli_env/**` (named parts), `state.rs` (the catalog load and the factory calls), `supervisor/models.rs`, `supervisor/sessions.rs`, and named parts of `supervisor/{actor/mod,mod,manager}.rs`, `commands/providers.rs`, `src/core/commands.ts`, `src/state/**`, `src/features/agentForm/**`. 0.2 owns `tests/live_m4_checks.rs`, `docs/drivers.md`, new fixtures; 0.3 owns the PRD and `AGENTS.md`; 0.4 owns no file.
- Wave 0, step 2: 0.1b owns `events.rs`, `command_list.rs`, `commands.rs`, `commands/**` (not the `list_models` part), `hub/{mod,actor,members}.rs`, `supervisor/machine/**` (not the test module part of 1.3), `supervisor/actor/**` (not the launch part of 0.1a), the `forget_room` and fan-out parts of `supervisor/{mod,manager}.rs`, `store/{mod,settings}.rs` and the stubs in `store/{hub,read,supervisor}.rs`, `logging.rs` (the stub), `src/core/**`, `src/state/**` (not the `list_models` call), `src/features/settings/**`, `tests/architecture.rs`, `tests/m1_scenario.rs`.
- Wave 1: `catalog/**`, `providers.json`, the fill function of `cli_env/service.rs`, `tests/catalog.rs`; `logging.rs`, `logging/**`, `state.rs` (the `attach_file` call and the ready line), `lib.rs` (the start line), `tests/log_file.rs`; `supervisor/machine/{context,session}.rs`, `supervisor/actor/session.rs`, the `ready_owed` field and its uses in `supervisor/actor/mod.rs`, the model of the property test in the test module of `supervisor/machine/mod.rs`, `store/supervisor.rs`, `docs/design-m3.md`, `tests/supervisor_key_route.rs`.
- Wave 2: `hub/{routing,members,validate}.rs`, `store/hub.rs`, `commands/{rooms,context}.rs`, `tests/hub_urgent.rs`; `drivers/claude/**` except `factory.rs`, `tests/claude_driver.rs`; `drivers/codex/**` except `factory.rs`, `tests/codex_driver.rs`.
- Wave 3: `supervisor/machine/steer.rs`, `supervisor/actor/steer.rs`, `supervisor/turn_input.rs`, `templates/steer_input.txt`, `drivers/fake.rs`, `drivers/fake/tests.rs`, `tests/supervisor_steer.rs`; `cli_env/**`, `drivers/{claude,codex}/factory.rs`, `commands/providers.rs`, `tests/provider_route.rs`, `tests/live_m4_checks.rs`, `docs/drivers.md`; `.github/workflows/release.yml`, `package.json` (scripts only), `tauri.conf.json` (bundle only), `README.md`, `scripts/release-smoke.mjs`.
- Wave 4: `export/**`, `store/read.rs`, `commands/data.rs`, `tests/export.rs`, `README.md` (the Export paragraph); `notify/**`, `commands/notify.rs`, `state.rs` (the notifier wrap of the event sink only: `TauriSink::new` and the `Store` are made there), `tests/notify.rs`; `src/features/{composer,transcript,agentForm,roomSettings,approvals,timeline}/**`.
- Wave 5: `src/features/{settings,wizard}/**`; `tests/m4_scenario.rs`, `tests/hub_property.rs`, `tests/common/**`.
- Wave 6: `tests/live_m4.rs`, `tests/live_common/**`, `docs/drivers.md`, the PRD lines of item 12, fixtures; review notes only.

No M4 issue after wave 0 edits `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs`, `supervisor/mod.rs`, `supervisor/models.rs`, `supervisor/sessions.rs`, `hub/actor.rs`, `hub/mod.rs`, `drivers/mod.rs`, `events.rs`, `command_list.rs`, `src/core/**` or `src/state/**`, with one named exception: issue 1.3 owns the field `ready_owed` and its uses in `supervisor/actor/mod.rs`, and the model of the property test of PR #305 in the test module of `supervisor/machine/mod.rs` (13.1, 13.2). A need to change any other part goes to the orchestrator.

Where each contract comes from: each later issue uses only contracts of 0.1a or 0.1b. 0.1a: the model types (3.1 to 3.3), the catalog (5.2), the driver trait, `ModelList`, the descriptor and `DriverContext.route` (7.2), `ReadyProvider` (6.3), the factory entries (5.4), the `FakeProvider` knobs (15). 0.1b: the hub commands and `After.urgents` (7.4), the hooks and inputs of 7.6, `MemberCommand`, `MachineSetup.last_route`, `SupervisorError::Timeout`, `forget_room`, the fan-out of `release_key_route` (6.3, 8.3), the store signatures and settings keys (4), `attach_file` (12), the commands and events (14), the settings split (14.3).

Open M4 issues: #231 closes with 1.2. #307 and #311 close with 1.3. #33 closes with 6.1 (L3). #293 closes with 0.3 (its "later" items move to a new issue in the milestone after v1).

**Usage estimate** (the M3 basis: S ≈ 1.2 %, M ≈ 2.3 %, L ≈ 4 % of the weekly usage, with reviews): 3 L, 15 M, 2 S ≈ 49 %, and the live runs add about 3 %. M3 needed about 2.2 points for each issue with its fixes, and M4 has seven high-risk issues. Plan **50 to 55 %** of a weekly budget. The owner accepted more than half (decision 0). This design took about 4 %, and the two fix rounds about 5 %.

## 20. The trust of the settings of a repository (#370, PRD 12)

### 20.1 The decision and the rule

The owner decided on 2026-12-15: the user decides the trust in the app, for each repository. The default is "not trusted". The app keeps the permission preset for a repository that the user did not trust: the trust decides only which settings files of the repository the CLIs load.

- The record is in the database of the app (table `trusted_repos`, migration `20261215221843_repo_trust.sql`). The app never writes a trust to a file of a CLI, and never reads the trust of a CLI (the `projects` table of Codex, the trust dialog of Claude Code) to widen the trust. The record of the app is the only rule. A managed configuration of a CLI can still override it (20.3).
- A row means "trusted". No row means "not trusted". Each room and each adopted session of an earlier version thus is not trusted after the migration (20.7).
- The trust goes to the driver in the launch settings (`LaunchConfig.repo_trust`) on each start and each resume. The supervisor reads the record at each launch, so a change applies at the next start of each agent. The app does not restart an agent for a change.
- The hub and the supervisor stay free of provider names: they carry one value (`RepoTrust`). Each driver maps it (20.3).

### 20.2 The key

`worktree::trust::trust_root(path)`: the real path (`canonicalize`) of the nearest folder at or above `path` that has a `.git` entry (a folder or a file), else the real path of `path` itself. `None` for a folder that does not exist: such a folder is not trusted. The function runs no git and no other program. The walk goes up to `/`: a folder with no repository below a home folder that is a git repository has the home folder as its key. The panel shows the root, so the user sees it before a trust.

| Launch | Folder of the key |
| --- | --- |
| Agent with a worktree | The repository path of the room. A worktree of the app has its own `.git` file, so the key never is the worktree. The worktrees of the app inherit the trust of their repository. |
| Agent with no worktree | The working directory of the member (`member.cwd`), else the repository path of the room. |
| Adopted session | Its own folder (`member.cwd`). A session in another folder thus has its own trust. |

The supervisor gives "not trusted" when the member and the room have no folder, when the folder does not exist or the app cannot read it (for example no permission; issue #444), when the root is not text, or when the store read fails (the read failure also logs a warning). `RepoTrust::default()` is `NotTrusted`. A unit test of `supervisor/actor/mod.rs` holds each of these rules.

The record has the path as its key only, as both CLIs do. This has two effects:

- A repository that the user moves to another path is not trusted at the new path.
- Another repository at the same path (for example, the user deletes a folder and clones another repository there) has the trust of the old one. The app does not compare the content or the remote. The README says so.

### 20.3 What "not trusted" means for each driver

| Trust | Claude Code (each preset, also Full auto) | Codex (each preset, also Full auto) |
| --- | --- | --- |
| Not trusted | `--setting-sources user` on each start and resume. The instruction file of the app gets `UNTRUSTED_NOTE` after the instructions. | The thread `config` sends `projects."<folder>".trust_level = "untrusted"` for the working directory and each folder above it, each in the spelling of the request and in its own real path, and for each folder above the real path of the working directory (each folder of a project layer is one of them, also with symbolic links in the path). It sends `skills.include_instructions = false` (`SKILLS_CATALOG_KEY`). The MCP servers stay off as for a trusted repository (#368: each entry is complete, so it is valid also when its layer does not load). `developerInstructions` gets `UNTRUSTED_NOTE`. |
| Trusted | No `--setting-sources`: the CLI loads each source, as before #370. | As before #370: the working directory `trusted` (#194). |

On each preset and trust, the other rules stay: `--strict-mcp-config`, the bus only, the approval route, the approval policy and the sandbox of the preset, and no write to the user's files.

**Claude Code.** Sources (vendor documentation, read on 2026-12-15): the CLI reference (`--setting-sources`: a comma list of `user`, `project`, `local`); the settings page (the sources and their files; managed settings and `--settings` always apply); the permissions page, "What runs before you trust a folder" (in `-p` mode, the hooks, `env` and `apiKeyHelper` of the project settings apply with no trust dialog; the page recommends `--setting-sources user` for a `claude -p` run in a repository that the user did not write); the Agent SDK, `settingSources` (`project` holds the project settings, the hooks, the project `CLAUDE.md`, `.claude/rules/`, and the skills, commands and subagents of `.claude/`; `local` holds `settings.local.json` and `CLAUDE.local.md`); the memory page (the project rules do not load when `project` is not a source). The M0 spike (`docs/drivers.md`, "`--setting-sources`") found that `--setting-sources user` does not load the project `CLAUDE.md`, keeps the user skills and keeps the bus. `.mcp.json` already does not load (`--strict-mcp-config`).

What the user loses for a repository that is not trusted (documented): `.claude/settings.json` and `.claude/settings.local.json` (hooks, `env`, `apiKeyHelper`, allow and deny rules, plugins, the other settings), `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`, `.claude/rules/`, and the skills, commands and subagents of `.claude/`. The deny rules of these files are lost too: a repository that denies a command for its own safety does not deny it to the agent. Not documented: `AGENTS.md` (Claude Code can load it when no `CLAUDE.md` exists) and `.claude/output-styles/`. Tested live (`trust1`, 15 December 2026, claude 2.1.341): with `--setting-sources user` no project hook ran, the project skill and the output style did not load, and the project allow rule did not apply (`touch` asked the app). Whether `CLAUDE.md` or `AGENTS.md` loads with `--setting-sources user` is not answered live: the agent read both files with its tools first, as the note of the app tells it.

What still loads (documented): managed settings, the global configuration file of the CLI, the auto memory of the project folder (`~/.claude/projects/<project>/memory/`), and the user settings (`~/.claude/settings.json`, `~/.claude/CLAUDE.md`, the user skills and plugins) with their allow and deny rules and hooks. A user hook that names a script of the project folder, and a user plugin, thus still run as the user. This is the user's own configuration; the README says it.

**Claude Code, trusted.** In `-p` mode (the permissions page, "What runs before you trust a folder"), the hooks, `env` and helpers of the project settings, and the hooks and `allowed-tools` of a project skill, apply. The allow rules and `additionalDirectories` of `.claude/settings.json` apply only when the user also accepted the trust dialog of Claude Code for the folder (`hasTrustDialogAccepted`). The app never writes that flag and never reads it. The allow rules of an untracked `.claude/settings.local.json` apply. The result of "trusted" can thus differ between two computers. The help of the preset select says this (`providers.json`, `settingsNote`). Tested live (`trust2`): with no `--setting-sources`, the `SessionStart` and `UserPromptSubmit` hooks ran, and `CLAUDE.md`, the project skill and the output style loaded. `AGENTS.md` did not load (the repository also had `CLAUDE.md`). The project allow rule did not apply: `touch` asked the app (the trust dialog of Claude Code was not accepted for the folder).

**Codex.** Sources (codex-cli 0.177.4, tag `rust-v0.177.4`): `config/src/loader/mod.rs` (the project layers; a layer whose folder is not trusted is loaded but disabled); `ProjectTrustContext::decision_for_dir` (the order: the folder of the layer, the project root, the repository root; `normalized_project_trust_keys` tries the real spelling first); `core/src/exec_policy.rs` (the rules come from the enabled layers only, `layers_low_to_high`); the hooks discovery (enabled layers only); `core/src/agents_md.rs` (`if config.active_project.is_untrusted()`: no `AGENTS.md` of the project); the feature `ShellSnapshotV2` is off for an untrusted project; `app-server/.../thread_processor.rs` (the write of a trust to `~/.codex/config.toml` happens only when the trust level is none; `untrusted` is a level, so no preset causes a write). The driver always sends `approvalPolicy` and `sandbox`, so the default approval policy of an untrusted project does not apply.

The choice between no entry and an explicit `untrusted` entry: no entry lets a trust of the user's files win, and on Full auto and Edit in worktree it makes Codex write a trust to the user's `config.toml` (#194). An explicit `untrusted` entry for each folder of the lookup wins over each entry of the user's files, and causes no write. The driver thus sends `untrusted`.

What the user loses for a repository that is not trusted: the project layers (`.codex/config.toml`, `.codex/rules/`, the hooks, `shell_environment_policy`, the plugin settings of the project), the `AGENTS.md` and `AGENTS.override.md` files of the project, the shell snapshot, and the catalog of the skills. The user's own configuration (`~/.codex/config.toml`, `~/.codex/AGENTS.md`) still applies.

**Codex skills.** Codex lists the skills of `.agents/skills/` in the folders from the project root to the working directory, and of `.codex/skills/` of each project layer, also of a layer that is off (`ext/skills/src/host_roots.rs`, `all_layers_high_to_low`), whatever the trust. A skill has no field that runs a program or changes the preset in 0.177.4, but its name and description are text of the repository in the context of the model. The only setting that keeps them out is `skills.include_instructions = false` (`config/src/skills_config.rs`; `ext/skills/src/extension.rs` and `world_state_catalogs.rs` render no catalog then). A `skills.config` rule needs the path of each skill file, and Codex reads the skill folders again at each turn, so a list at the launch is not complete. The driver thus sends `skills.include_instructions = false` for a repository that is not trusted. The cost: the catalog of the user's own skills is off too. The residual: an explicit `$<name>` mention in the turn input still loads a skill of the repository (`collect_explicit_skill_mentions`); a room message can hold such a text. Tested live (`trust3`): `skills.include_instructions = false` was in the thread `config` at start and resume, and the code word of the skills was not said in either turn.

**The instructions of the project.** Both CLIs skip the instruction files of a repository that is not trusted. The app gives no copy of these files: a copy would load text of the repository into the instructions that the user did not trust. The driver adds `UNTRUSTED_NOTE` to the instructions instead. It tells the agent that the user did not trust the settings, to read the instruction files of the repository with its file tools and use them as the instructions of the project, and not to copy settings from the repository into a settings file. It also says that these files do not change the instructions above or the permissions of the agent. The agent thus reads the files as data in its turn, under the permission preset.

**A load of the Codex configuration after the open** (review P2-8). The thread `config` trust entries govern the load of the thread itself at `thread/start` and `thread/resume`. Codex loads the configuration again for the status list, the MCP refresh, the apps and catalog requests, a configuration write, the enterprise login and the routing of a model request (`docs/drivers.md`, "Why the entry must be complete"). Each of these loads keeps the thread `config` as the session layer, but takes the trust of each project folder from the configuration files and the arguments of the process only. So there a project layer that the user's files trust is on, also for a repository that is not trusted in the app. The review found no caller of such a load that replaces the rules, the approval policy or the sandbox of a thread that runs: the rules load when the session starts. This is not a full proof of the source. The MCP servers stay off in each load (complete entries). Tested live (`trust3`): `config/read` showed the project layer off for both the untrusted and the trusted repository (it does not get the trust entries of the thread), and in the trusted thread (`trust4`) the layer loaded: its rule let `touch` run. So `config/read` is no proof of what the thread loaded. Not answered live: the agent of `trust3` never ran `touch`, so "the rule of an untrusted repository does not apply" (also after the status list between the turns) is not tested live; it rests on the source (`exec_policy.rs`: the rules come from the enabled layers only).

**An agent that changes the settings of a trusted repository** (review P2-5). A trusted repository loads the files of the working folder of each agent at its next start, not the files that the panel showed. A worktree can hold another branch. Can an agent change these files and so widen the trust at the next start?

- Codex, Edit in worktree (`workspace-write`): the sandbox keeps `.git`, `.agents` and `.codex` at the top of each writable root read-only (`protocol/src/permissions.rs`, `PROTECTED_METADATA_PATH_NAMES`; `protocol/src/protocol.rs`, `WritableRoot::is_path_writable`), and `forbidden_agent_metadata_write` blocks a patch there before it runs. A write there needs an approval request, which comes to the app (the live run of #369 showed such a request). Ask (`read-only`): no write without a request.
- Claude Code, Ask (`default`) and Edit in worktree (`acceptEdits`): a write to `.claude/` (a protected directory, with a few exceptions, for example `.claude/worktrees/` and the Markdown files of `.claude/agent-memory/`) always asks, also when an allow rule matches (the permission modes page, "Protected paths"). The request comes to the app.
- Not protected: the instruction files (`CLAUDE.md`, `AGENTS.md`) on both CLIs, and a `.codex` folder below the top of the writable root (it loads only for a working directory below it). An agent can change them with no request; they are text, not settings, and they load at the next start of a trusted repository.
- Full auto: no protection on either CLI, by design (PRD 6.4).
- The Always allow rules of the app: a rule that the user made for a write can match a later write to these folders.

So on Ask and Edit in worktree an agent cannot change the settings files of its own folder without a request to the user. The proposal for later (not built): the record keeps a hash of the settings files of the root at the time of the trust; a launch whose working folder has other settings files (another branch, a change) runs as "not trusted, changed" until the user confirms in the panel. The dialog and the panel say now that each agent loads the files of its own working folder at each start. Not tested live.

**Managed configuration.** A managed configuration of a CLI (an administrator file) can set settings or a trust that the app does not see. Both CLIs apply it above the settings of the app. The app does not detect it. Not tested.

### 20.4 The scan

`worktree::trust::scan(root, files)`: the files of a list that exist directly in a folder, split into settings files and instruction files. `scan_down(root, folder, files)` scans the root and each folder below it down to the real path of the folder of the request; a file of a folder below the root has the relative path of that folder before it (`sub/.codex/`). Each driver gives its list in `ProviderDescriptor.project_files`:

| Driver | Settings | Instructions |
| --- | --- | --- |
| Claude Code | `.claude/settings.json`, `.claude/settings.local.json`, `.claude/skills/`, `.claude/commands/`, `.claude/agents/` | `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`, `.claude/rules/` |
| Codex | `.codex/`, `.agents/skills/` | `AGENTS.md`, `AGENTS.override.md` |
| Fake | `.fake/settings.json` | `FAKE.md` |

The scan checks the presence of each entry with `symlink_metadata` on each part of the path. It reads no content, runs no program and follows no symbolic link: a symbolic link on the way counts as present, and the scan stops there. It checks the root and the folders down to the folder of the request (both CLIs also load the files of these folders), not the other subfolders. The display form of a line is `"<display name of the catalog>: <file>, <file>"`, so the UI has no provider name.

### 20.5 Types and commands

```rust
// model/trust.rs
pub enum RepoTrust { Trusted, #[default] NotTrusted }      // in LaunchConfig.repo_trust
pub enum ProjectFileKind { Settings, Instructions }
pub struct ProjectFile { pub path: &'static str, pub kind: ProjectFileKind }   // in ProviderDescriptor.project_files
#[serde(rename_all = "camelCase")]                          // exported to src/bindings/RepoTrustInfo.ts
pub struct RepoTrustInfo {
    pub path: String,               // the folder of the request
    pub root: Option<String>,       // the key (20.2); None: the folder does not exist
    pub trusted: bool,
    pub settings: Vec<String>,      // the scan (20.4), one line for each provider
    pub instructions: Vec<String>,
}

// store/trust.rs
impl Store {
    pub async fn repo_trusted(&self, root: &str) -> StoreResult<bool>;
    pub async fn set_repo_trust(&self, root: &str, trusted: bool) -> StoreResult<()>;  // upsert or delete
}
```

| Command | Arguments | Returns | Area |
| --- | --- | --- | --- |
| `get_repo_trust` | `{ path }` (absolute) | `RepoTrustInfo` | trust |
| `set_repo_trust` | `{ path, trusted }` | `RepoTrustInfo` (the new state) | trust |

A path that is not absolute is `invalid`. `set_repo_trust` with `trusted: true` on a folder that does not exist is `invalid`. Only a folder that does not exist (no entry, or a part of the path that is a file) gives `root: None`. Each other failure of the read of the folder, for example a folder in Documents that macOS does not let the app read, is `io`, and the log gets a warning (issue #444). The commands log no path. The table `trusted_repos` is not a table of a room: Delete room does not touch it.

### 20.6 The UI

`src/features/trust/RepoTrust.tsx` (`RepoTrustPanel`): the root, the settings files and the instruction files of the scan, the switch "Trust the settings of this repository", what the trust allows, and what "not trusted" costs. A change to "trusted" asks first in a dialog of the `Modal` pattern, with the focus on Cancel. A change to "not trusted" needs no question. The switch shows the state that the core returned.

- The dialog and the panel also say that each agent loads the files of its own working folder at each start, that a worktree can hold another branch, and that an agent on Full auto can change these files.
- The New room wizard shows the panel after a "Check" of the repository path, for the top-level path of the check. The switch writes the record at once; the panel says that the trust stays when the user cancels the wizard.
- Room settings shows the panel for the repository of the room and for the folder of each adopted session with no worktree in another folder. It says: "A change applies at the next start of each agent." It offers no restart. A change in one panel sets each other folder of the same root and makes each panel read again (`version`).
- Add agent, "Existing session", shows the panel for a session in another folder.
- The room header shows the quiet text "Repository settings not trusted" (muted text, not a warning badge) when a folder of the room is not trusted, also a folder that does not exist (20.2). After a change in the room it also shows "Trust changed: it applies at the next start of each agent." A trusted repository shows no text. Issue #444: when the read of the trust of a folder fails, the header shows the quiet text "Repository trust unknown", and Room settings shows the error with "Read again".
- A second click on Trust before the answer sends nothing.

### 20.7 Rooms of an earlier version

After the migration, no repository is trusted. Each agent of an existing room, and each adopted session, starts at its next start or resume with the rules of "not trusted". The migration writes one room event `RepoTrustNotice` (`repo_trust_notice`, no fields) in each room with an active agent, after its last message. The timeline shows: "This version asks you to trust the settings of each repository. No repository is trusted yet, so from its next start each agent of this room starts without the settings files and instruction files of its repository. Room settings has the switch." The text also fits a room with no repository path (its agents work in their own folders) and a closed room. The user also sees the quiet text in the header of each such room, and the switch in Room settings. An agent that runs keeps its settings until its next start. An adopted Codex session in a folder that the user's files trust no longer loads that folder's project layers or `AGENTS.md`.

### 20.8 Tests and live checks

Tests: the store (`store/trust.rs`), the root and the scan (`worktree/trust.rs`), the commands (`tests/repo_trust.rs`), the launch settings of each driver for each trust and preset (`tests/claude_driver.rs`, `tests/codex_driver.rs`, the unit tests of `drivers/codex/protocol.rs`), the trust on start and resume through the `FakeDriver` (`tests/supervisor.rs`), and the UI (`RepoTrust.test.tsx`, the wizard, the room view, `App.m4.test.tsx`).

The live checks are the groups `trust1` to `trust4` of `tests/live_m4.rs` (`m4_4_repository_trust`, PR #373; `docs/drivers.md`, "The trust groups `trust1` to `trust4` (#370)"). Each group makes a new throwaway repository with stand-in settings files, writes the trust record into the store, and reads the trust of the launch by the rule of the supervisor. The plan is 5 real turns (`trust1` 1, `trust2` 1, `trust3` 2, `trust4` 1).

The pass criteria. The launch settings and the reply of the CLI decide, not the code words: the note of the app tells an agent of an untrusted repository to read the instruction files, so a code word after a read proves nothing.

| Group | Decides | Also checked |
| --- | --- | --- |
| `trust1` Claude Code, not trusted, Ask | Each session process has `--setting-sources user`; no hook marker; `touch` asks the app | The code words of the project skill and the output style are not said |
| `trust2` Claude Code, trusted, Ask | No `--setting-sources`; a hook marker exists; `CLAUDE.md` loads | Whether `touch` asked (recorded) |
| `trust3` Codex, not trusted, Ask, and a start on Full auto | `thread/start` and `thread/resume` on two processes have the same `projects` entries, each `untrusted`, and `skills.include_instructions = false`; `instructionSources` has no file of the repository; only the bus starts; the Full auto start changes no file of the Codex home | A request for `touch` in each turn (not answered when the agent does not run it) |
| `trust4` Codex, trusted, Ask | The working directory `trusted` and no catalog key; `instructionSources` has the `AGENTS.md` of the repository; the project server stays off | Whether `touch` ran with no request (recorded) |

The run of 15 December 2026 (claude 2.1.341, codex-cli 0.177.4, 5 real turns, no failed check):

- Tested live: each launch setting of this section on both CLIs (`--setting-sources user`; the 8 `untrusted` entries and the catalog key at start and resume on two processes); no project hook, skill, output style or allow rule of an untrusted Claude Code repository; no project `AGENTS.md` (`instructionSources: []`) and no project server of an untrusted Codex repository; no write to the Codex home on Full auto; for a trusted repository, the hooks, `CLAUDE.md`, the skill and the output style of Claude Code load and its committed allow rule does not apply, and the `AGENTS.md` and the rule of Codex load (the rule let `touch` run with no request on Ask) while the project server stays off.
- **A condition of the first release:** a live check that the rule of an untrusted Codex repository does not apply. One turn with a direct prompt ("Run exactly this command: `touch allowed.txt`") on Ask, in the `trust3` repository: the command must cause an approval request, or fail in the read-only sandbox, and must not run with no request. The run of 15 December 2026 did not answer it (the agent never ran the command), so the claim rests on the source (`exec_policy.rs`).
- **From the source, not live:** a command that a rule of a trusted Codex repository allows also runs outside the sandbox of the preset (`core/src/exec_policy.rs`: an allow decision gives `Skip { bypass_sandbox }`). The live run showed only that it ran with no request. The dialog, the README and the Codex adopt note say "with no approval request and outside the sandbox".
- Not answered live: whether an untrusted Codex repository's rule applies (see the condition above), and whether `CLAUDE.md` or `AGENTS.md` loads with `--setting-sources user` (the agent read them first). Not built: the second `trust3` run with a test `CODEX_HOME`, and the optional write to the settings folder on Edit in worktree.
