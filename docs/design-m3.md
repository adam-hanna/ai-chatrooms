# Engineering design for M3

This document fixes the contracts that the M3 code is built on (PRD 13, M3 "Sessions and context"; epic #29). It adds to `docs/design.md` (M1) and `docs/design-m2.md` (M2). Both stay valid. Read the PRD sections that each part names, then the two earlier designs, then this document.

Rules for a reader who builds from this document:

- The code blocks are the contract. An issue changes a contract only with a change to this document in the same PR, and it edits only the files that it owns (section 18 and `docs/design-m3-issues.md`).
- Where this document changes a rule of an earlier design, section 15 names the rule. Each other rule stays.
- Where this document and the PRD differ, section 16 lists the difference. Issue 0.3 (wave 0) corrects the PRD.
- Section 17 lists the decisions of the owner. Each one has the options and the recommendation, and the design follows the recommendation.
- Items with the mark "M4" can exist in the types. M3 code does not implement them.

The vendor facts in this document come from `docs/drivers.md` (Claude Code 2.1.335 and 2.1.341, codex-cli 0.158.0) and from the vendor documentation, read on 10 December 2026. Each fact that `docs/drivers.md` does not record has the mark **not tested** and a live check in section 14.3.

## 1. Scope

In M3 (PRD 13, epic #29):

| Area | PRD | Section |
| --- | --- | --- |
| Permission presets Ask, Edit in worktree, Full auto, with the mapping of each driver. The end of the interim rule "each agent runs on Full auto" | 6.4, 12, 13 | 5, 7 |
| Approvals tray: Allow once, Always allow for this agent, Deny with a reason, the keyboard. The `approvals` table | F6, 10, 11.7 | 7, 13 |
| The member state `needs_approval`. A request blocks only its own agent | 8.1 | 7.3 |
| Context meter on the member card, or "not reported" | 11.4 | 8.1 |
| Manual compaction with keep text, automatic compaction at the threshold, provider compaction | F5, 8.4 | 8.2 to 8.4 |
| Card re-injection after a compaction (the roster, brief and prompt updates come again) | 8.4 | 8.5 |
| Restart with handoff. The context policy `compact`, `restart`, `manual` of each agent | 8.5 | 8.6, 8.7 |
| The moderator bus tool `request_compact` | 9 | 11.3 |
| Adopt an existing session: list, paste an ID, confirm, resume, the card as a turn. No worktree | F3, 8.2 | 9 |
| Edit of a running agent: model, effort, preset, context policy, role, prompt | 6.3, 11.6 | 10.1 |
| Stop turn (decision 1) | F4 | 10.2 |
| Failure handling: Start fresh. The 30-minute warning and the rate-limit hold exist since M1 and M2 | 8.6 | 9.4 |
| Agent transcript drawer | 11.5 | 13.4 |
| The settings page, group "Defaults for new agents" only (#52, decision 3) | 11.8 | 12 |
| #263: a `can_use_tool` request that is too large | 8.6 | 5.2 |

Not in M3:

- **M4.** Urgent messages and steer (F4, decision 1). The bus tool `permission_prompt` and the fallback with one process for each turn (decision 2). A change of the moderator in a running room (decision 6). An "Always allow" rule that is wider than one exact input (decision 5). The other groups of the settings page (providers, notifications, data, defaults for new rooms), `providers.json`, desktop notifications, export, delete room, the installer, rotating log files.

## 2. Module map changes and ownership

```
src-tauri/
  migrations/<ts>_m3_sessions.sql   The one M3 migration (section 4.1).
  templates/                         handoff_request.txt, handoff_first_turn.txt, adopt_first_turn.txt,
                                     start_fresh.txt (all new); protocol_card.txt (one new rule)
  src/
    model/
      approvals.rs        New. ApprovalId, ApprovalState, ApprovalAnswer, ApprovalView, ApprovalRuleView.
      context.rs          New. ContextPolicy, ContextReport, ContextRequest, ContextTrigger,
                          CompactionCause, RestartReason.
      settings.rs         AgentDefaults (new), AgentSettings (new).
      events.rs           New room event kinds (section 3.4).
    store/
      approvals.rs        New. The approvals table. A supervisor table, not a hub table.
      settings.rs         New. AgentDefaults in app_meta.
      hub.rs, read.rs, supervisor.rs   The new methods of section 4.2.
    drivers/
      mod.rs              The trait additions of section 5.1.
      claude/, codex/     Section 5.2 and 5.3.
      fake.rs             New scripted steps (section 14).
    supervisor/
      machine/            Replaces machine.rs (wave 0 moves it). mod.rs keeps the M1 and M2 rows
                          and the dispatch. approval.rs, context.rs, session.rs, control.rs hold
                          the M3 rows (section 6.3).
      actor/              Replaces actor.rs (wave 0 moves it). mod.rs keeps the loop. approval.rs,
                          context.rs, session.rs run the M3 effects.
      sessions.rs         New. The session list task (as models.rs, design-m2 6.6).
      turn_input.rs       The new blocks and first turns (section 11.5).
      card.rs             The card revisions (section 8.5).
    hub/
      members.rs          New. EditMember, RequestCompact, the supervisor room events, ResetSeen.
      batch.rs            The [you] block revisions.
      validate.rs         The checks of an adopted member and of AgentSettings.
    bus_mcp/tools.rs      request_compact.
    commands/             New areas: approvals.rs, context.rs, sessions.rs, settings.rs,
                          transcript.rs. members.rs gets edit_member, stop_turn, start_fresh.
  tests/
    supervisor_approvals.rs, supervisor_context.rs, supervisor_sessions.rs   New.
    hub_members.rs        New. EditMember, RequestCompact, ResetSeen, adopt.
    m3_scenario.rs        New. The "done when" scenario with FakeProvider (section 14.1).
    live_m3.rs            New. The same with the real CLIs (section 14.2).
spikes/                   The live checks of wave 0 (section 14.3).
src/
  features/approvals/     New. The approvals tray.
  features/transcript/    New. The transcript drawer.
  features/settings/      New. The settings page (defaults for new agents).
  features/agentForm/     The preset select, the context policy, the Existing session tab.
  features/members/       The context meter, Compact, Restart, Stop turn, Edit, Start fresh.
```

Module rules that change:

| Module | Change |
| --- | --- |
| `supervisor` | Writes the `approvals` table (store/approvals.rs). Calls each new driver method. Still no provider name. |
| `hub` | Reads `sessions` (the owner of a vendor session ID) for the adopt check. Writes no `approvals` row. |
| `commands` | `commands/settings.rs` and `commands/approvals.rs` (rules only) call the store directly. Each other new command goes through the hub or the supervisor. |

Hard rules stay: no provider name in `hub/`, `supervisor/`, `bus_mcp/`, `store/`, `model/`, `worktree/`. A text that names a provider behaviour (for example the Codex sandbox warning of an approval) comes from the driver as data (section 5.1).

## 3. Shared types (`model/`)

### 3.1 Enums

Each enum keeps the rules of design 2.1 (`as_str`, `ALL`, `FromStr`, snake_case).

```rust
// Changed enums (new values at the end)
pub enum MemberErrorKind { /* M1, M2 values */
    SessionNotFound,    // new: the resume of an adopted session found no such session (section 9.3)
    SessionBusy,        // new (#308): another process of the CLI still has the session open (section 9.3)
}
pub enum TurnEventKind { Text, ToolCall, ToolResult, Error,
    Permission,         // new: a permission request and its answer (section 7.5)
}

// New enums
pub enum ContextPolicy { Compact, Restart, Manual }          // members.context_policy (PRD 8.5)
pub enum ContextTrigger { Human, Moderator, Threshold }      // who asked for a compaction or a restart
pub enum CompactionCause { Requested, Provider }             // model copy; drivers/mod.rs re-exports it
pub enum RestartReason { Handoff, StartFresh }
pub enum ApprovalState { Open, Allowed, Denied, Closed }     // Closed: ended with no answer (section 7.4)
pub enum FirstTurnKind { Plain, Adopted, Handoff, StartFresh }   // which first turn (section 6.5)
```

`TurnTrigger` has `Compact` and `Handoff` since M1. M3 writes `Handoff` for the turn that asks for the note. The step of a compaction is not a turn (PRD 6.1): it writes no `turns` row.

### 3.2 Context and settings (`model/context.rs`, `model/settings.rs`)

```rust
/// The context of one agent, as the meter shows it (PRD 11.4). In MemberStatus.
pub struct ContextReport {
    pub tokens: u64,
    pub window: Option<u64>,     // None: tokens and no percent
    pub stale: bool,             // a compaction came after this value (PRD 8.4)
    pub at: UnixMillis,
}

/// A request for the context of one agent.
pub enum ContextRequest {
    Compact { keep: Option<String> },   // the human, with the "what to keep" text
    Restart,                            // the human: restart with handoff
    ByPolicy,                           // the moderator or the threshold: the policy decides
}

/// The editable settings of a running agent (PRD 11.6). edit_member replaces all of them.
pub struct AgentSettings {
    pub role: String,
    pub prompt: String,
    pub model: Option<String>,          // None: the default of the CLI
    pub effort: Option<Effort>,
    pub permission_preset: PermissionPreset,
    pub context_policy: ContextPolicy,
    pub compact_threshold: u8,          // percent, 50..=95
}

/// The settings page, group "Defaults for new agents" (PRD 11.8, #52). app_meta key
/// `settings.agent_defaults`, JSON. `#[serde(default)]`: a missing key gives Default.
pub struct AgentDefaults {
    pub permission_preset: PermissionPreset,   // EditWorktree (PRD 6.4)
    pub worker_policy: ContextPolicy,          // Compact
    pub moderator_policy: ContextPolicy,       // Restart
    pub compact_threshold: u8,                 // 75
    pub worktree: bool,                        // true (D10)
}
pub const COMPACT_THRESHOLD_RANGE: RangeInclusive<u8> = 50..=95;
```

`MemberStatus` gets two fields, each `#[serde(default)]`:

```rust
pub struct MemberStatus { /* M1, M2 fields */
    pub context: Option<ContextReport>,        // the last report, kept in every state
    pub queued: Option<QueuedContext>,         // a compaction or a restart waits for idle
}
pub enum QueuedContext { Compact, Restart }
```

The supervisor writes both with `SetStatus` (section 8.1). The status already goes through the hub (design 4.1), so the UI gets the meter in `member://changed`.

### 3.3 Rows (`model/rows.rs`)

```rust
pub struct Member {   // M1, M2 fields, then:
    pub context_policy: ContextPolicy,       // NULL in an M1 or M2 row: Restart for the moderator, else Compact
    pub compact_threshold: u8,               // NULL: 75
    pub prompt_rev: u32,                     // + 1 at each change of the prompt (section 11.4)
    pub adopt_session: Option<SessionId>,    // the vendor ID of an adopted session (section 9)
}
pub struct ContextRevs { pub roster: u32, pub brief: u32,
                         #[serde(default)] pub prompt: u32 }   // new field
pub struct Approval {
    pub id: ApprovalId, pub member_id: MemberId, pub room_id: RoomId, pub turn_id: Option<TurnId>,
    pub permission_id: PermissionId,         // the ID of the driver
    pub tool: String, pub input_json: String, pub match_key: String, pub note: Option<String>,
    pub state: ApprovalState, pub remember: bool, pub reason: Option<String>,
    pub created_at: UnixMillis, pub answered_at: Option<UnixMillis>, pub revoked_at: Option<UnixMillis>,
}
```

### 3.4 Room events (`model/events.rs`)

New values of `RoomEventKind`. The supervisor reports them through the hub (section 11.2).

```rust
pub enum RoomEventKind { /* M2 values */
    MemberJoined { member: MemberId, catch_up: CatchUpKind,
                   #[serde(default)] adopted: bool },          // changed: adopted
    Compacted { member: MemberId, cause: CompactionCause, trigger: Option<ContextTrigger>,
                before_tokens: Option<u64>, after_tokens: Option<u64> },
    CompactionFailed { member: MemberId, trigger: ContextTrigger },
    Restarted { member: MemberId, reason: RestartReason, trigger: Option<ContextTrigger> },
    RestartFailed { member: MemberId },
    MemberEdited { member: MemberId },
    FullAutoNotice { members: Vec<MemberId> },   // only the M3 migration writes it (decision 8)
}
```

The timeline shows `FullAutoNotice` as: "These agents run on Full auto because an earlier version had no other preset: … Use Edit to change it." `Compacted.trigger` is `None` for a provider compaction. `after_tokens` is `None` when the hub appends the event. The hub writes it later into the same row (section 8.4), and emits `room://event` again with the same `id`.

### 3.5 View types (`model/view.rs`, `model/approvals.rs`)

Each new field has `#[serde(default)]` where an older value has no such field.

```ts
type RoomSummary = { /* M1, M2 fields */ needsApproval: number };   // active agents in needs_approval
type MemberView  = { /* M1, M2 fields */ contextPolicy: ContextPolicy; compactThreshold: number;
                     context: ContextReport | null; queued: QueuedContext | null;
                     adopted: boolean };                    // adopt_session is set: worktree locked
type ProviderStatus = { /* M1 fields */ capabilities: CapabilityView };
type CapabilityView = { compact: boolean; compactKeep: boolean; setModelLive: boolean;
                        contextUsage: boolean; permissionRequests: boolean; listSessions: boolean;
                        interrupt: boolean };
type NewAgent  = { /* M1, M2 fields */ permissionPreset: PermissionPreset;   // default edit_worktree
                   contextPolicy: ContextPolicy | null;   // null: the default of the role
                   compactThreshold: number | null };     // null: 75
type NewMember = { /* M2 fields */ adopt: AdoptSession | null };
type AdoptSession = { sessionId: string; cwd: string; terminalClosed: boolean };
type SessionOption = { id: string; firstPrompt: string;  // at most 200 characters
                       cwd: string; lastActive: number };
type ApprovalView = { id: string; roomId: string; memberId: string;
                      memberName: string | null;           // null: the member row is missing
                      roomName: string | null;             // the room of the member
                      tool: string;
                      input: string;                       // the exact input, as JSON text
                      cwd: string | null; note: string | null; state: ApprovalState;
                      reason: string | null; remember: boolean; createdAt: number;
                      answeredAt: number | null };
type ApprovalAnswer = { kind: "allow_once" } | { kind: "always_allow" }
                    | { kind: "deny"; reason: string | null };
type ApprovalRuleView = { id: string; memberId: string; tool: string; input: string; createdAt: number };
type TranscriptTurn = { id: string; trigger: TurnTrigger; state: TurnState; input: string;
                        contextTokens: number | null; inputTokens: number | null;
                        outputTokens: number | null; startedAt: number; endedAt: number | null;
                        events: TranscriptEvent[] };
type TranscriptEvent = { idx: number; kind: TurnEventKind; payload: string };  // JSON text
```

`NewAgent.permissionPreset` has the default `edit_worktree` in serde, so a template of M2 with no such field reads as Edit in worktree. The wizard fills each new agent from `AgentDefaults` (section 12), not from the serde default.

## 4. Store

### 4.1 The migration

One migration, `src-tauri/migrations/<timestamp>_m3_sessions.sql`, from `pnpm migration:new m3_sessions`.

```sql
-- The M3 schema (docs/design-m3.md, section 4.1).
ALTER TABLE members ADD COLUMN prompt_rev INTEGER NOT NULL DEFAULT 0;
ALTER TABLE members ADD COLUMN adopt_session TEXT;      -- vendor session ID of an adopted session
-- One active member for each adopted vendor session (section 9.2). The check of the hub reads
-- it too, so a second adopt of the same ID fails also before the first resume wrote a row.
CREATE UNIQUE INDEX one_adopter ON members(adopt_session)
  WHERE adopt_session IS NOT NULL AND removed_at IS NULL;
-- The first turn of the session completed (section 6.5). NULL: the first turn must come again
-- at the next resume (adopted and restarted sessions only).
ALTER TABLE sessions ADD COLUMN ready_at INTEGER;
UPDATE sessions SET ready_at = started_at;               -- each M1 and M2 session is ready

CREATE TABLE approvals (
  id            TEXT PRIMARY KEY NOT NULL,
  member_id     TEXT NOT NULL REFERENCES members(id),
  room_id       TEXT NOT NULL REFERENCES rooms(id),
  turn_id       TEXT,
  permission_id TEXT NOT NULL,             -- the ID of the driver (request_id, JSON-RPC id)
  tool          TEXT NOT NULL,
  input_json    TEXT NOT NULL,             -- the exact input
  match_key     TEXT NOT NULL,             -- from the driver (section 5.1)
  note          TEXT,                      -- from the driver, for example the Codex sandbox warning
  state         TEXT NOT NULL,             -- open | allowed | denied | closed
  remember      INTEGER NOT NULL DEFAULT 0,-- 1: an "Always allow" rule (state allowed)
  reason        TEXT,                      -- the deny reason
  created_at    INTEGER NOT NULL,
  answered_at   INTEGER,
  revoked_at    INTEGER                    -- the user removed the rule
);
CREATE INDEX approvals_open ON approvals(member_id) WHERE state = 'open';
CREATE INDEX approval_rules ON approvals(member_id, match_key)
  WHERE remember = 1 AND revoked_at IS NULL;
-- The adopt check and the session list filter: is a vendor session ID known to the app?
CREATE INDEX sessions_by_vendor ON sessions(vendor_session_id);

-- Decision 8: one notice in each room that has an active agent on Full auto from M1 or M2.
INSERT INTO room_events (room_id, at_seq, type, payload_json, created_at)
  SELECT m.room_id, r.next_seq - 1, 'full_auto_notice',
         json_object('members', json_group_array(m.id)),
         CAST(strftime('%s', 'now') AS INTEGER) * 1000
  FROM members m JOIN rooms r ON r.id = m.room_id
  WHERE m.kind = 'agent' AND m.removed_at IS NULL AND m.permission_preset = 'full_auto'
  GROUP BY m.room_id;
```

`members.context_policy`, `members.compact_threshold`, `sessions.origin` and `sessions.handoff_note` exist since `0002_m1_core.sql`. M1 and M2 rows keep `context_policy` and `compact_threshold` `NULL`: the row mapping gives the defaults of section 3.3. `compact_threshold` is `REAL`: the mapping rounds it to the nearest integer and clamps it to `COMPACT_THRESHOLD_RANGE`, and a test reads 74.6, 10.0 and 120.0. Rows with `permission_preset = 'full_auto'` stay Full auto (decision 8). The data step adds the room event `FullAutoNotice` (section 3.4) once, so the user sees that these agents got Full auto from an earlier version and can change it with Edit.

### 4.2 Store API additions

The rules of design 3.3 apply. `approvals` is a supervisor table: `tests/architecture.rs` adds it to the supervisor list. `rooms`, `members` and `room_events` stay hub tables.

```rust
impl SupervisorStore {
    // Approvals (store/approvals.rs)
    pub async fn open_approval(&self, approval: &NewApproval) -> StoreResult<Approval>;
    /// open -> allowed | denied. `Conflict` when the row is not open (an answer after a close).
    pub async fn answer_approval(&self, id: &ApprovalId, state: ApprovalState, remember: bool,
                                 reason: Option<&str>) -> StoreResult<Approval>;
    /// open -> closed for one request, or for each open request of the member (`None`).
    pub async fn close_approvals(&self, member: &MemberId, permission: Option<&PermissionId>)
        -> StoreResult<Vec<Approval>>;
    /// Startup: each open row -> closed. No process of an earlier core lives (design 4.5).
    pub async fn close_all_open_approvals(&self) -> StoreResult<Vec<Approval>>;
    // Sessions (store/supervisor.rs)
    /// PRD 8.5 step 2 (section 8.6): writes the note into the session row `id` and ends
    /// that row, in one statement. A row that ended with a note keeps its first `ended_at`
    /// (a repeat is harmless). `NotFound` with no such row, or for a row that ended with no
    /// note. Only this method and `end_open_session` with `keep_note` write a note, each
    /// into a row as it ends: an open row never has one.
    pub async fn end_session_with_note(&self, id: &SessionRowId, note: &str) -> StoreResult<()>;
    /// `Effect::EndSession` (#306): ends the open row of the vendor session `vendor`, in one
    /// statement. `keep_note`: the row takes the note of the newest ended row of the member
    /// as it ends (the lost session of a handoff, 6.5). `Ok(false)` and no write when the
    /// member has no open row of `vendor` (it ended before, it never opened, another row is
    /// open): a late or repeated end never ends a newer row.
    pub async fn end_open_session(&self, member: &MemberId, vendor: &SessionId, keep_note: bool)
        -> StoreResult<bool>;
    /// The first turn of the session `vendor` completed: `ready_at` of its open row (section
    /// 6.5). `NotFound` when the member has no open row of `vendor` (#306: never an older row).
    pub async fn mark_session_ready(&self, member: &MemberId, vendor: &SessionId)
        -> StoreResult<()>;
    /// What the actor needs at its start to choose the first step (section 6.5).
    pub async fn start_facts(&self, member: &MemberId) -> StoreResult<StartFacts>;
}
pub struct StartFacts {
    /// The open session row: its vendor ID, its origin, and whether its first turn completed.
    pub open_session: Option<OpenSessionFacts>,
    /// `members.adopt_session` when the member has no session row at all.
    pub adopt: Option<SessionId>,
    /// The note of the newest ended session row of the member, when no later row exists,
    /// or when the only later row is the open row with the origin `restarted` that is not
    /// ready: a handoff that no new session has completed (8.6).
    pub handoff_note: Option<String>,
}
pub struct OpenSessionFacts { pub vendor: SessionId, pub origin: SessionOrigin, pub ready: bool }

impl HubWriter {
    /// Also writes permission_preset, context_policy, compact_threshold, adopt_session.
    pub async fn create_room(..); pub async fn add_member(..);   // changed
    /// Replaces the AgentSettings of an active agent. A new role adds roster_rev + 1, a new
    /// prompt adds prompt_rev + 1. Returns the row after the change and the room.
    pub async fn edit_member(&mut self, member: &MemberId, settings: &AgentSettings)
        -> StoreResult<(Member, Room)>;
    /// seen := the smaller value of seen and `card`, for each part (section 8.5).
    pub async fn reset_seen(&mut self, member: &MemberId, card: &ContextRevs) -> StoreResult<()>;
    /// Writes after_tokens into the last Compacted event of the member that has none.
    /// `None` when there is no such event.
    pub async fn measure_compaction(&mut self, member: &MemberId, after: u64)
        -> StoreResult<Option<RoomEvent>>;
}

impl Store {
    pub async fn open_approvals(&self) -> StoreResult<Vec<Approval>>;            // all rooms, oldest first
    pub async fn approval(&self, id: &ApprovalId) -> StoreResult<Option<Approval>>;
    pub async fn approval_rules(&self, member: &MemberId) -> StoreResult<Vec<Approval>>;
    pub async fn revoke_rule(&self, id: &ApprovalId) -> StoreResult<()>;          // rules only
    /// The member of each session row with this vendor ID, also an ended one (D9), or of
    /// an active member whose `adopt_session` is this ID.
    pub async fn session_owner(&self, vendor: &SessionId) -> StoreResult<Option<MemberId>>;
    /// The vendor IDs of each session row of the provider and each `adopt_session` of an
    /// active member of the provider (the session list filter, 9.1).
    pub async fn vendor_sessions(&self, provider: &ProviderId) -> StoreResult<HashSet<SessionId>>;
    /// The highest seq of a `done` delivery of the member (the handoff note, 8.6).
    pub async fn last_done_seq(&self, member: &MemberId) -> StoreResult<Option<Seq>>;
    /// The transcript drawer: the last `limit` turns before `before`, newest last, with events.
    pub async fn transcript(&self, member: &MemberId, before: Option<&TurnId>, limit: u32)
        -> StoreResult<Vec<(TurnRow, Vec<TurnEventRow>)>>;
    // store/settings.rs
    pub async fn agent_defaults(&self) -> StoreResult<AgentDefaults>;
    // Phone issue 1.3 (docs/design-phone.md, section 11.2): `Ok(false)` and
    // no write when the stored preset is not `expected_preset`.
    pub async fn set_agent_defaults(&self, defaults: &AgentDefaults, expected_preset: PermissionPreset)
        -> StoreResult<bool>;
}
```

- `revoke_rule` is a supervisor write that the command does directly: no other code writes a rule after its answer, and the actor reads the rules again on `RulesChanged` (section 7.2).
- Query plans: `open_approvals` and `close_approvals` use `approvals_open`, `approval_rules` uses `approval_rules`, `session_owner` uses `sessions_by_vendor` and `one_adopter`. A test checks each plan, as design 3.3 does.
- `add_member` gives `Conflict` when `one_adopter` refuses the row: the store is the last guard of the adopt check (9.2).
- `RoomSummary.needsApproval` is the count of active agents whose `status_json` has the state `needs_approval`. `RoomSummary::from_room` counts it from the member rows. The hub emits `RoomChanged` from `set_member_status` when that count changes (wave 0 builds this in `hub/actor.rs`, as it emits the quiet flag).
- Wave 0 writes `end_session_with_note`, `mark_session_ready` and `start_facts` for real: the M1 start path calls `start_facts` at once. Issue #306 adds `end_open_session`; the actor uses it for `EndSession`. `end_session(id)` of design 3.3 stays for the manager (the row of a removed member with no actor).

## 5. Drivers

### 5.1 Contract changes (`drivers/mod.rs`)

```rust
#[async_trait]
pub trait AgentDriver: Send {   // M1 methods, then:
    /// One session by its vendor ID, for a pasted ID (PRD F3). `UnknownSession` when the
    /// CLI does not know it. Starts no turn.
    async fn describe_session(&mut self, id: &SessionId) -> DriverResult<SessionSummary>;
    /// Changed: `None` is the default of the CLI (section 10.1).
    async fn set_model(&mut self, model: Option<&str>, effort: Option<Effort>) -> DriverResult<()>;
}
pub enum Decision { Allow, Deny { reason: Option<String> },
    DenyAndStop,   // new: deny the request and stop the turn in one answer (section 10.2)
}
#[async_trait]
pub trait DriverFactory: Send + Sync {   // M1 methods, then:
    /// The capabilities of each driver of this factory, with no process (for the UI).
    fn capabilities(&self) -> Capabilities;
}
pub enum DriverEvent { /* M1 values; changed: */
    PermissionRequest(Box<PermissionRequest>),   // in a box: see "Adjustments of the contracts issue (#270)"
}
pub struct PermissionRequest {
    pub id: PermissionId,
    pub tool: String,
    pub input: serde_json::Value,   // the exact input, for the tray
    pub key: String,                // the match key of an "Always allow" rule (section 7.2)
    pub note: Option<String>,       // a warning for the tray, in the words of the driver
}
pub enum DriverError { /* M1 values */
    /// The change is valid, but this process cannot apply it. The supervisor resumes the
    /// session in a new process with the new LaunchConfig (section 10.1).
    RestartNeeded(&'static str),
    /// #308: another process of the CLI still has the session open, so this process
    /// cannot resume it now. The text is for the user and holds no session ID (section 9.3).
    SessionBusy(String),
}
pub struct Capabilities { /* PRD 6.1 fields */ pub interrupt: bool }   // new field
pub use crate::model::CompactionCause;   // moved to model (section 3.1)
```

Rules of the contract (each one adds to design 2.2):

- **Permission requests.** The driver sends `PermissionRequest` while the turn of the request runs, and at most one event for each `id`. It sends `PermissionClosed { id }` when the request ends with no answer: the turn ends, the process exits, a cancel of the CLI arrives, or the tool call of the request ends. `answer_permission` of an `id` that is not open returns `Ok` and writes nothing (the answer came after the close). `Decision::Deny { reason }` gives the reason to the agent (5.2, 5.3). No answer ever carries a rule that the CLI writes to a file (PRD 12).
- **`key`** is the canonical JSON text (keys sorted, no white space) of the tool and of the parts of the input that decide the action. It leaves out each part that only explains the action (the Codex `reason`). Two requests with the same `key` ask for the same action.
- **`compact(keep)`** returns when the CLI confirmed the compaction, or an error. The `Compacted { cause: Requested }` event comes before the return. The step is not a turn: no `TurnStarted`, no `TurnCompleted`.
- **`set_model`** and **`set_permission_preset`** apply from the next turn. They are called only while no turn runs. `RestartNeeded` is not a failure. `set_model(None, ..)` means the default of the CLI: the Codex driver sends the `isDefault` model of `model/list` (a thread keeps its last model, #10); the Claude driver returns `RestartNeeded` (a new process with no `--model` uses the default). `effort: None` is the same rule for the effort.
- **`DenyAndStop`** denies the request and ends the turn as `Interrupted`. Only Stop turn uses it (10.2).
- **The silence warning** (PRD 8.6) does not count a turn while one of its requests waits, on each driver.
- **`interrupt`** stops the running turn. Its `TurnCompleted { Interrupted }` follows. With no running turn it returns `Ok` and sends nothing (PRD 6.1).
- **`interrupt` and `answer_permission` return after the write to the CLI.** They never wait for an answer of the CLI: the result of the interrupt is the `TurnCompleted` event, and the result of an answer is the next events of the turn. The actor calls them next to a running turn and reads no driver event during the call, so it gives each call a short time limit (`SIDE_CALL_LIMIT`, 2 s); a later result is `Timeout`.
- **`Timeout` does not mean "not sent".** The writer of a driver can still write the line after the actor dropped the call. So a repeat must be harmless: a second `interrupt` with no running turn returns `Ok` and sends nothing, and a second answer to an `id` that is closed or answered returns `Ok` and writes nothing. A failed `Interrupt` goes to `Machine::on_interrupt_failed` (10.2).
- **`list_sessions(cwd)`** gives the sessions whose working directory is `cwd`, newest first, at most 50. It does not filter the sessions of the app: the supervisor does (section 9.1).
- **`Capabilities`** of both drivers are the tested values of PRD 6.1, and `interrupt: true`. `steer` stays `false` in M3 (decision 1).

### 5.2 Claude Code (`drivers/claude/`)

| Need | Mechanism | Source |
| --- | --- | --- |
| Presets | Ask: `--permission-mode default`. Edit in worktree: `acceptEdits`. Full auto: `bypassPermissions`. Each preset also gets `--permission-prompt-tool stdio`, `--allowedTools mcp__room`, `--strict-mcp-config` | drivers.md "Permission presets"; C5 (#271): on `acceptEdits` with the three flags, the bus call and a `Write` in the worktree cause no request |
| Edit in worktree and git | `git commit` in the worktree sends a `can_use_tool` request (`Bash`); after `allow` the commit exists. Each commit thus asks (decision 4 stands) | C3 (#271) |
| Request | `control_request` with `subtype: "can_use_tool"`: `id` = `request_id`, `tool` = `tool_name`, `input` = `input`, `key` = `{"tool":tool_name,"input":<input with the parts below left out>}`, `note` = none | #7 |
| Match key | Left out of the input for each tool: `description` (a text of the model). For `Bash` also `timeout`. Each other member stays (for example `command`, `file_path`, `content`, `run_in_background`) | #7 ("The request") |
| Allow | `{"behavior":"allow","updatedInput":<the input of the request>}`. Never `updatedPermissions` | #7 |
| Deny | `{"behavior":"deny","message":<reason, or "The human denied this action.">}`. With no `interrupt` member | #7 |
| Deny and stop | `{"behavior":"deny","message":"The human stopped this turn.","interrupt":true}`: the turn ends with a `result` with `subtype: "error_during_execution"`, `terminal_reason: "aborted_streaming"`, `is_error: true` and one `permission_denials` entry. The `terminal_reason` gives `Interrupted` (stopped, not failed). The long-lived process stays alive. Only for `DenyAndStop` | #7; C4 (#271) |
| Close with no answer | At the `result` of the turn, at the exit, and at a `control_cancel_request` for the `request_id` | C4 (#271): an interrupt while a request waits gives at once a `control_cancel_request` with its `request_id` |
| Two open requests | The driver keeps each open `request_id`; the tray holds several requests of one member. Two parallel tool calls gave two requests open at the same time, and both `allow` answers worked | C4 (#271) |
| A request that is too large (#263) | The driver reads the start of a long line (#170). When it reads `"type":"control_request"`, a `request_id` and the subtype `can_use_tool`, it answers deny with the message `The app could not read this request because it is too large. Do the action in smaller steps.`, and sends `Error { kind: Other, recoverable: true }` with the same text. With no readable `request_id`, the M1 rule stays: no timer, and the silence warning (decision 7) | design 5.4 (a lost `control_request`) |
| Compact | User message `/compact <keep>` while idle. Success only with `system/compact_boundary` or `compact_result: "success"` before the `result` | #6 |
| Context | The meter comes from the stream where it can: `context_tokens` = `input_tokens + cache_read_input_tokens + cache_creation_input_tokens` of the last `assistant` event of each turn, with the `Usage` of the turn `result`. `context_window` = `maxTokens` of `get_context_usage`: the window that the CLI fills before it compacts (400000 for `haiku` with no setting), not `modelUsage.contextWindow` (the model window, 1000000), because the threshold of 8.2 must come before the compaction of the CLI. The request is costly: claude 2.1.341 ignores `detail: "summary"` and makes the counting calls of the full form. So the driver sends it at most one time after a turn, never in a loop: after the first `result` of each process, and after the first `result` after a `set_model`. It keeps the value for the other turns. Issue #458 adds one request after each compaction with no turn (8.3 step 5, 8.4): its `totalTokens` gives the `Usage` after the compaction, with the known window. Its `maxTokens` never changes the window or the due window request, because `maxTokens` directly after a compaction is not tested. A prompt replaces a request after a compaction that waits when the window request is due. Before the first value the window is `None` (the UI shows tokens with no percent). The setup lists of the reply (`memoryFiles`, `mcpTools`, `skills`, `slashCommands`, `agents`, `categories`, `messageBreakdown`, `gridRows`) are never logged; #274 adds them to "Never log" in `docs/drivers.md` | #6 (`maxTokens` 400000 after the first reply, 1000000 before it); C6 (#271). **Not tested:** `maxTokens` after a compaction and after `set_model` |
| Model and effort | `set_model`, `apply_flag_settings` (`effortLevel`), then `get_settings` | #5 |
| Preset change | Between Ask and Edit in worktree: `set_permission_mode`. To or from Full auto: `RestartNeeded` | #7 (bypass needs a launch flag) |
| Interrupt | `{"subtype":"interrupt","cancel_queued":true}`. While a request waits: a `control_cancel_request` for that request, the reply `{"cancelled": [], "still_queued": []}`, and a `result` with `error_during_execution` / `aborted_streaming` (`Interrupted`), within 1 ms; the command does not run | #5; C4 (#271) |
| Stream facts of M3 | Each turn of a long-lived process starts with a new `system/init` line: it is not a new session. The line `{"type":"system","subtype":"vcs_state_changed",…}` (after a commit) is ignored. An exit code 1 after a stop that the app asked (stdin closed) is not a crash | C3, C4 (#271) |
| Tested version | 2.1.341 (the M2 live test and #271) joins 2.1.335 in `TESTED_VERSIONS`, with the fixtures of `tests/fixtures/claude-2.1.341/` | #271 |
| Compaction summary | The synthetic `user` event of a compaction gives no `TextDelta` and no transcript row (PRD 12) | #6 |
| List sessions | The scan of `projects/<directory name>/*.jsonl` of #3, for one working directory | #3 |
| Describe a session | The scan of each `projects/*/<id>.jsonl`: the first file with that name and a `cwd` | #3; the CLI resumes across projects (vendor page) |
| Adopt | `resume` with the vendor ID, from the `cwd` of the session, with `--system-prompt-snapshot off` | #4, #196; a session of an interactive terminal: **not tested** (live test) |

The driver never logs the first prompt of a session above debug level, and never logs the lines of "Never log" in `docs/drivers.md`.

### 5.3 Codex (`drivers/codex/`)

| Need | Mechanism | Source |
| --- | --- | --- |
| Presets | `approvalPolicy` and `sandbox` on each `thread/start` and `thread/resume`; `approvalPolicy` and `sandboxPolicy` on each `turn/start` | #12 |
| Ask | Decision 4: `approvalPolicy: "on-request"`, `sandbox: "read-only"`. **This changes the meaning of Ask on Codex**: an edit asks, a command that only reads runs with no request, and a command that writes is blocked by the sandbox with no request unless the model asks to run it with no sandbox. Claude Ask asks for such a command. `untrusted` is still accepted by 0.158.0, and `granular` works only with snake-case members (`sandbox_approval`, `rules`, `mcp_elicitations`) and the `experimentalApi` capability; the design keeps `on-request` + `read-only` | vendor page; C1 (#271): each case as above (the "no request" cases with a model that obeyed a prompt with no escalation) |
| Edit in worktree | `on-request`, `workspace-write`. `sandboxPolicy` on each `turn/start`: `excludeTmpdirEnvVar: true`, `excludeSlashTmp: true`, `writableRoots: []`. Decision 4 stands: no git folder is writable, and each commit asks. In the sandbox `git commit` fails with no request (`index.lock`: operation not permitted, exit 128); with `sandbox_permissions: "require_escalated"` a request comes with a `reason`, and after Allow once the commit exists. A write from the sandbox to `<common dir>/config`, `<common dir>/hooks/`, `<common dir>/info/` and `<worktree gitdir>/HEAD` fails. A narrowed `writableRoots` option stays later work. The app does not use `command/exec`: with `writableRoots: []` it cannot write even in its `cwd` | C2 (#271). **Not tested:** whether a model asks for the escalation by itself after a failed commit |
| Full auto | `never`, `danger-full-access` | #12, #194 |
| Project trust | `config.projects."<cwd>".trust_level = "trusted"` on each preset and for each member, also an adopted session (decision 11) | #194 |
| Requests | `item/commandExecution/requestApproval`: `tool` = `commandExecution`, `input` = `{command, cwd, reason}`, `key` = `{"tool":…, "command":…, "cwd":…}`, `note` = `After Allow, this command runs with no sandbox. It can change files outside the working directory.` `item/fileChange/requestApproval`: `tool` = `fileChange`, `input` = `{changes}` of the `item/started` with the same `itemId`, `key` = `{"tool":…, "changes":…}`, no note | #12 |
| `id` | The JSON-RPC `id` of the request as text, with the thread. The driver keeps each open request. Two requests can be open at once on one thread (C7, second run) | #12 |
| Decisions | A request lists `availableDecisions`: `accept`, `acceptWithExecpolicyAmendment`, `cancel` for a command. `decline` is not in that list and still works. The driver does not filter its answer by the list. The app never sends and never offers `acceptWithExecpolicyAmendment` | C1 (#271) |
| Allow | `{"decision":"accept"}`. Never `acceptWithExecpolicyAmendment` (it can write the configuration of the user) | #12; C1, C2 (#271) |
| Deny | `{"decision":"decline"}`, then, when a reason is set, `turn/steer` with `expectedTurnId` and the text `The human denied the last request. Reason: <reason>`. An interrupt drops a reason steer that the driver did not send yet (AGENTS.md: a stop cancels each steered message that has not started) | #12 (one test) |
| Deny and stop | `{"decision":"cancel"}`: `serverRequest/resolved` comes, the item completes with `status: "declined"`, and the turn ends with `status: "interrupted"` (`Interrupted`). The command does not run | C7 (#271), turn 2 |
| Close with no answer | `serverRequest/resolved` for an `id` with no answer, `turn/completed`, the exit | `turn/completed` and the exit: #12. After `turn/interrupt` no `serverRequest/resolved` comes for an open request: `turn/completed` `interrupted` closes it (C7, second run) |
| Silence warning | No warning while a request of the turn waits (5.1) | PRD 8.6 |
| Compact | `thread/compact/start {threadId}`. Success at `item/completed` of the `contextCompaction` item and the end of that turn. No keep text | #11 |
| Context | `thread/tokenUsage/updated`, but not inside a compaction | #11 |
| Model and effort | The driver keeps them and sends `model` and `effort` on the next `turn/start` | #10 |
| Preset change | The driver keeps it and sends it on the next `turn/start` | #12 |
| Interrupt | `turn/interrupt {threadId, turnId}` after `turn/started`. While a request waits, the turn ends `interrupted` at once, with no `serverRequest/resolved` for the open requests, and no command runs (C7, second run). The fallback stays as a safety net. Fallback: when an open request of the turn gets no `serverRequest/resolved` within 5 s after `turn/interrupt`, the driver answers each open request with `cancel` (the deny and stop of Codex, which ends the turn `interrupted`). A repeat is harmless (5.1) | #10; C7 |
| Errors | `error` with `codexErrorInfo.responseTooManyFailedAttempts.httpStatusCode: 429` and `willRetry: false`, then `turn/completed` `failed`, came with the rate limits of the account at 0 % used. The M2 rule stays the one rule: HTTP 429 in `codexErrorInfo` gives `ErrorKind::RateLimited` (`drivers/codex/parser.rs`, `error_kind`; design-m2 6.5), so the member waits in a `RateLimited` hold. The texts say that the provider reported a rate limit; no text says that the subscription limit is reached | C7 (#271), turn 1 |
| Stream facts of M3 | Codex writes one `ERROR` line to stderr for each declined or cancelled action (`patch rejected by user`, `TurnAborted`). These are not failures | #271 |
| List sessions | `thread/list {cwd, sourceKinds: ["cli","vscode","exec","appServer"], sortKey: "updated_at", limit: 50}`. The threads of the app-server have `source: "vscode"`, so the list holds the threads of the app too; the filter of 9.1 removes them by ID | #8; C9 (#271) |
| Describe a session | `thread/read {threadId, includeTurns: false}`: `cwd`, `preview`, `updatedAt`, `status`. It starts no turn | C9 (#271) |
| Adopt | `thread/resume` with the full thread `config` (design 2.2, #205) | a thread of the TUI: the M3 live test, run 3 (#285) |
| Busy thread | `thread/resume` gives error -32600 "thread <id> already has an active writer" while another process of Codex holds the thread (on codex-cli 0.177.4, the managed service of the TUI). The driver returns `SessionBusy` (`drivers/codex/driver.rs`, `session_busy`, the one match of the text). If `thread/read` gives this error, the driver also returns `SessionBusy`, not `UnknownSession` (not tested) | #308; the M3 live test, run 1 (#285) |

## 6. Supervisor

### 6.1 Commands

```rust
pub enum SupervisorCommand {   // M1, M2 values, then:
    AnswerApproval { approval: ApprovalId, answer: ApprovalAnswer, reply: Reply<()> },
    RulesChanged(MemberId),
    Context { member: MemberId, request: ContextRequest, trigger: ContextTrigger, reply: Reply<()> },
    StopTurn { member: MemberId, reply: Reply<()> },
    StartFresh { member: MemberId, reply: Reply<()> },
    MemberEdited(MemberId),
    ListSessions { provider: ProviderId, cwd: PathBuf, reply: Reply<Vec<SessionOption>> },
    DescribeSession { provider: ProviderId, id: SessionId, reply: Reply<SessionOption> },
}
pub enum MemberCommand {       // M1, M2 values, then:
    Answer { approval: ApprovalId, answer: ApprovalAnswer, reply: Reply<()> },
    RulesChanged,
    Context { request: ContextRequest, trigger: ContextTrigger, reply: Reply<()> },
    StopTurn { reply: Reply<()> },
    StartFresh { reply: Reply<()> },
    Edited,
}
type Reply<T> = oneshot::Sender<Result<T, SupervisorError>>;

pub trait SupervisorLink {     // M1, M2 methods, then (each returns at once):
    fn member_edited(&self, member: MemberId);
    fn context_request(&self, member: MemberId, request: ContextRequest, trigger: ContextTrigger);
}
```

`SupervisorError` gets `NotRunning` (Stop turn with no turn, `invalid`), `NotAnswerable` (an approval that is not open, `invalid`) and `Unsupported(&'static str)` (the capability is off, `invalid`). Issue #577 adds `NotRecorded { rule }` (`database`): the store did not write the answer of the human, so the agent got no answer and, with "Always allow" (`rule`), no rule exists. Its text ends with "The request is still open: answer it again." `AnswerApproval` finds the member from the store row, then sends `Answer` to its actor. An `Answer` that reaches no actor, or that the actor did not take before it ended (a Close of the room, a Remove), gets `NotAnswerable`, "this request ended before the answer", and not `Stopped` or `UnknownMember`: the stop closed the request, and the agent gets no answer (#593). `ListSessions` and `DescribeSession` run as the model list does (design-m2 6.6): one task in the `JoinSet` of the manager, with a driver of the member ID `sessions:<provider id>`, `Limits::start`, no cache. The task removes each session whose vendor ID is in `Store::vendor_sessions` and cuts `firstPrompt` to 200 characters.

### 6.2 Member states (PRD 8.1)

M3 reaches the two states that wait since M1: `needs_approval` (section 7.3) and `compacting` (compaction and handoff, sections 8.3 and 8.6).

| State | Claim | `Wake` | A driver event `Compacted { Provider }` |
| --- | --- | --- | --- |
| `needs_approval` | No: a turn runs | Sets `want_claim` for the end of the turn | Room event, seen reset (8.5). No state change |
| `compacting` | No | Sets `want_claim` for the end of the step | As above |

The hub counts both states as work for the quiet flag (design-m2 5.5). Neither takes a turn slot.

### 6.3 Hook files (wave 0)

The wave 0 contracts issue moves `machine.rs` to `machine/mod.rs` and `actor.rs` to `actor/mod.rs` with `git mv`, and adds these files with stubs. The dispatch of `mod.rs` calls them. Each later issue fills its own file, and no M3 issue after wave 0 edits `machine/mod.rs`, `actor/mod.rs` or `manager.rs`.

| Hook | File | Called by | Stub |
| --- | --- | --- | --- |
| `Machine::on_permission(event)`, `on_answer`, `on_approval_opened`, `on_rules`, `close_approvals(out)`, `on_approval_effect_failed`; `permission_turn()` | `machine/approval.rs` | `on_driver_event`, `Input::Answer`, `Input::ApprovalOpened`, the end of a turn, `Stop`, `Exited`, a failed approval effect or `PermissionLog` | Log, the two `PermissionLog` rows (`by: app`), answer `Deny` with no reason |
| `Machine::on_context(request, trigger)`, `on_compacted(event)`, `on_usage(event)`, `due_context_step(out) -> bool`, `on_compact_result`, `on_compact_result_in_error`, `on_handoff_turn_end`, `on_handoff_turn_aborted`, `on_handoff_done`, `on_handoff_end_failed`, `on_input_turn_end`, `keep_text`, `on_context_effect_failed` | `machine/context.rs` | `Input::Context`, the driver events, the step to `idle` and the `held` rule of 8.2, `CompactDone` (also in `error`), the end or the abort of the handoff turn, the success (before the new session starts) or the failure of `EndSessionWithNote` | M2 behaviour (usage to the transcript, compaction logged) |
| `Machine::on_start_fresh`, `on_edited`, `due_apply_step(out) -> bool`, `on_applied`, `on_applied_in_error` | `machine/session.rs` | `Input::StartFresh`, `Input::Edited`, the step to `idle`, `Applied` (also in `error`) | `NotImplemented` error to the reply |
| `Machine::on_stop_turn`, `on_interrupt_failed` | `machine/control.rs` | `Input::StopTurn`; a failed `Interrupt` (`TurnRunning`, `Timeout`, `NoSession`, `Exited`), with no backoff | `NotImplemented`; a log |
| `actor::approval::{open, answer, close, close_stale, transcript}` | `actor/approval.rs` | the effects of 7.x, `PermissionLog`; `close_stale` by the manager at startup | `NotImplemented`; `close_stale` and `transcript` do nothing |
| `actor::context::{compact, measure, reset_seen, handoff_first_turn}` | `actor/context.rs` | the effects of 8.x; the first turn `Handoff` | `NotImplemented` |
| `actor::session::{apply, adopt_first_turn, start_fresh_first_turn}` | `actor/session.rs` | `Effect::Apply`; the first turns `Adopted` and `StartFresh` | `NotImplemented` |

Each hook file keeps its state in its own struct: `ApprovalPart`, `ContextPart`, `SessionPart` and `ControlPart` in `Machine`, and `ApprovalHooks`, `ContextHooks` and `SessionHooks` in `Actor`. Wave 0 builds `Effect::RoomEvent` (the hub call `MemberEvent`) and `Effect::EndSessionWithNote` in `actor/mod.rs`, so that #279 and #280 both use them with no edit of a file of the other. A failed `RoomEvent` is logged and not sent again: no state depends on it, and the hub can refuse it for good. The machine does not know the ID of its member: it puts an empty `member` into the event, and the actor writes the ID of its member into each of `Compacted`, `CompactionFailed`, `Restarted` and `RestartFailed` before the hub call (#280), as it does for `OpenApproval`.

At the step to `idle` the machine calls, in this order: `due_apply_step` (a pending Edit, 10.1), then `due_context_step` (a queued compaction or restart, 8.2), then the M1 claim. Each `due_*` returns `true` when it started a step: the claim then waits for the end of that step.

Wave 0 also builds, in `machine/mod.rs` and `actor/mod.rs`, each part of section 6.5 that the M1 start path uses: the start facts, the first turn kind, the origin of `OpenSession`, `MarkReady`, and the adoption rows of 9.3. Thus 3.1 (handoff) and 3.2 (adoption, Start fresh) fill only their hook files: the start of a session is one rule, in the M1 call state of the machine.

### 6.4 New inputs and effects

```rust
pub enum Input {   // M1, M2 values, then:
    Answer { approval: ApprovalId, answer: ApprovalAnswer },
    ApprovalOpened(PermissionId, StoreResult<ApprovalId>),   // the result of OpenApproval
    RulesChanged(Vec<ApprovalRule>),
    Context { request: ContextRequest, trigger: ContextTrigger },
    CompactDone(DriverResult<()>),            // the result of compact
    StopTurn,
    StartFresh,
    Edited(AgentSettings),
    Applied(DriverResult<()>),                // the result of set_model or set_permission_preset
    HandoffEnded(StoreResult<()>),            // the result of EndSessionWithNote (8.6)
}
pub enum Effect {  // M1, M2 values; changed:
    PromptFirstTurn(InputId, FirstTurnKind),  // the actor renders the text of the kind (11.5)
    OpenSession { vendor: SessionId, route: Route, origin: SessionOrigin },
    // new:
    MarkReady { vendor: SessionId },          // the first turn of the session `vendor` completed (#306)
    EndSession { vendor: SessionId, keep_note: bool },   // changed (#306): the M1 end names its row;
                                              // `keep_note` for the lost session of a handoff (6.5)
    OpenApproval(NewApproval),
    /// The actor first writes `record` (the store refuses an answer to a closed request
    /// with `Conflict`), then answers the driver. A `Conflict` sends no driver answer.
    AnswerPermission { id: PermissionId, decision: Decision,
                       record: Option<(ApprovalId, ApprovalState, bool /* remember */)> },
    CloseApprovals(Option<PermissionId>),     // None: each open request of the member
    Interrupt,
    Compact(Option<String>),                  // the keep text for the driver
    RoomEvent(RoomEventKind),                 // through the hub (11.2)
    MeasureCompaction(u64),
    ResetSeen,                                // the actor sends the revisions of the card of this process
    PromptHandoff(InputId),                   // the handoff request turn (8.6)
    EndSessionWithNote { vendor: SessionId, note: String },  // one store write: the note and the end of the
                                              // row of `vendor`; the result is `HandoffEnded` (8.6)
    PermissionLog { turn: TurnId, log: PermissionLog },  // one `permission` row of the transcript (7.5)
    Apply { model: Option<Option<String>>, effort: Option<Option<Effort>>,
            preset: Option<PermissionPreset> },   // only the parts that changed
    Reply(Result<(), SupervisorError>),       // the answer to the command of this step (#270)
}
```

M3 adds no effect that starts or resumes a driver. Each restart is a sequence of M1 effects, so the M1 call state (`Call::Launch`, `take_launch_call`) stays the one rule for a start:

| Step | Effects, in order | First turn |
| --- | --- | --- |
| Restart with handoff (8.6) | `EndSessionWithNote { vendor, note }` alone; at `HandoffEnded(Ok)`: `DropDriver`, `Start`. At `HandoffEnded(Err)` nothing ends and nothing starts | `Handoff` |
| Start fresh (9.4) | `DropHandoffNote` (M4, #311: `docs/design-m4.md`, 13.1), `EndSession { open session, keep_note: false }` (only with an open session), `SetStatus(starting)`, `DropDriver` (only when a driver is left), `Start`, `RoomEvent(Restarted { StartFresh })`. A Start fresh that waited for a pending call comes in the step of the call result, after the effects of that result (for example its `DropDriver`) | `StartFresh` |
| Resume gives `UnknownSession` (M1 row, 6.5) | `EndSession { open session, keep_note }` with `keep_note` only for the kind `Handoff`, `DropDriver`, `Start` | the kind of the lost row (`Handoff`, `StartFresh`), else `Plain` |
| Reload (10.1) | `DropDriver`, `Resume(open session)` | none (an M1 resume) |
| Adopt (9.3) | `Resume(adopt vendor ID)`; at `Resumed(Ok)`: `OpenSession { origin: Adopted }` | `Adopted` |

`Debug` of each new value prints no input, no keep text, no note and no reason (design 4.2, the redaction rule). The termination property of design 4.2 adds the new inputs: each step that starts a driver call ends with its result input, and no `due_*` step starts again before a turn or a human action (8.2).

### 6.5 Start facts and first turns

The actor reads `Store::start_facts` at its start and gives it to `Machine::with_setup(MachineSetup { facts, settings, capabilities, rules }, ids)`. `Machine::new(open_session, ids)` stays for the M1 and M2 tests. At `Begin` the machine chooses:

| Facts | First steps | First turn |
| --- | --- | --- |
| An open session that is ready, or with the origin `started` | M1 `Resume` | none (M1) |
| An open session with the origin `adopted` that is not ready | `Resume` | `Adopted` again (a crash in the adoption turn, PRD 8.2 step 3) |
| An open session with the origin `restarted` that is not ready | `Resume` | `Handoff` again, with the note of the earlier row |
| No open session, `adopt` set | `Resume(adopt)`, then `OpenSession { Adopted }` | `Adopted` |
| No open session, `handoff_note` set | `Start` | `Handoff` (a crash between the end of the old session and the first turn of the new one) |
| No open session | M1 `Start` | `Plain` (M2: `first_turn.txt` or the catch-up) |

- A session that the machine starts in the same actor with a pending kind (`Handoff`, `StartFresh`) keeps that kind for its `PromptFirstTurn`. A crash before the new row opens loses only the kind `StartFresh`: when the Start fresh ended an open row, the next start is `Plain`, which also has the catch-up of `members.catch_up`. A Start fresh with no open row ends no row (for example after `HandoffEnded(Ok)` in `error`). So each Start fresh first clears the note that waits for the next start (`DropHandoffNote`, M4: `docs/design-m4.md`, 13.1, issue #311). Then a stop of the core before the first turn of the new session completes never gives a `Handoff` start with an old note.
- A resume of a session that is not ready can give `UnknownSession` (the CLI lost the session before its first turn completed; a crash of the core is not necessary). The M1 row applies: the row ends and a new session starts, with the kind of the lost row (not for an adoption, 9.3). For the kind `Handoff` the row ends with `EndSession { keep_note: true }`: the store copies the note of the newest ended row into the row that ends, in one statement. `start_facts` does not change: the newest ended row has the note, so the first turn of the new session finds it, also after a crash (the row "No open session, `handoff_note` set"). The row of a Start fresh ends with no note, so no old note comes back (9.4). Before #306 the row ended with no note, and the member went to `error` with a lost note.
- The new session row of `Start` opens at the first `TurnStarted` (M1). The origin is `restarted` for `Handoff` and `StartFresh`, else `started`.
- At the completion of a first turn of the kind `Adopted`, `Handoff` or `StartFresh` with the stop reason `Completed` the machine sends `MarkReady { vendor }` of its open session. A failed or interrupted first turn sends none: the agent possibly did not read the first turn, so the next start runs it again. A `MarkReady` that finds no open row of `vendor` (its `OpenSession` failed and waits for the retry, also while an older row waits for its `EndSession`) marks the row when the `OpenSession` of `vendor` succeeds. An end of the row of `vendor` cancels that mark. A `Plain` first turn sends none, because a row with the origin `started` needs no ready mark. Thus the M1 and M2 effect sequences do not change.
- `PromptFirstTurn(id, kind)`: the actor renders `Plain` as in M2, and calls the hook of the kind (`actor::context::handoff_first_turn`, `actor::session::adopt_first_turn`, `actor::session::start_fresh_first_turn`) for the others.

## 7. Permission presets and approvals (PRD 6.4, F6, 11.7)

### 7.1 Presets

- The interim rule of M1 and M2 ends. The hub writes the preset of `NewAgent` (default from `AgentDefaults`, section 12). `LaunchConfig.permission_preset` carries it. Each driver maps it as sections 5.2 and 5.3 say.
- Full auto keeps the warning badge in the members panel and in the timeline (PRD 12). The agent form shows the badge text next to the option.
- An adopted session gets the preset of the agent form (PRD F3).
- The bus tools never ask, on each preset (PRD 6.4). The scenario test and live check C5 prove it for the new combinations.

### 7.2 "Always allow" rules

- A rule is an `approvals` row with `remember = 1`, `state = allowed`, `revoked_at` `NULL` (PRD 10). Its `match_key` is the `key` of its request.
- The actor reads the rules of its member at its start (`Store::approval_rules`) and gives them to the machine. A new rule of an answer goes into the machine when the store has written its row: the actor then reads the rules again and gives `RulesChanged`, as for a revoke. A rule whose record failed thus never allows a request (#278).
- A request matches a rule when the `key` is equal (decision 5). The machine then answers `Allow` with no row in the tray, and writes one `Permission` transcript event that names the rule.
- A rule belongs to one member. It lives as long as the member, over each restart, resume and handoff. The user removes it in the Edit dialog (section 13.5).

### 7.3 The flow in the machine

The state before the first open request is `running` or `starting` (a first turn, also the adoption turn, can call a tool). The machine keeps it as `resume_state` and goes back to it when no request stays open.

| State | Input | Next | Effects |
| --- | --- | --- | --- |
| `running`, `starting`, `needs_approval` | `PermissionRequest` that matches a rule | as before | `AnswerPermission(Allow, record: None)`, `Transcript` |
| `running`, `starting` | `PermissionRequest`, no rule | `needs_approval` | `OpenApproval`, `SetStatus`, `Transcript` |
| `needs_approval` | another `PermissionRequest`, no rule | `needs_approval` | as above (several requests can be open) |
| `compacting` (the handoff request turn) | `PermissionRequest` | `compacting` | `AnswerPermission(Deny("Do not call a tool now. Reply with the handoff note only."), record: None)`, `Transcript`. No tray row |
| `needs_approval` | `ApprovalOpened(Err)` | as before | `AnswerPermission(Deny("The app could not record this request."), record: None)` |
| `needs_approval` | `Answer` of an open request | `resume_state` when no request stays open, else `needs_approval` | `AnswerPermission` with the record, `SetStatus`, `Transcript`. Always allow: the rule goes into the machine after the store wrote it (`RulesChanged`). #577: when the store does not write the record, the actor gives the effect back to the machine in the same step, with no back-off, and the request is open again (`needs_approval`) before the reply. The actor does not perform the `PermissionLog` of that answer and the `SetStatus` of the step: the transcript gets a decision row only for the answer that the store wrote, and the member does not show `running` between. The reply is then `NotRecorded`; after a store `Conflict` it is `NotAnswerable`, with no reopen |
| `needs_approval` | `PermissionClosed` | as above | `CloseApprovals(Some(id))` |
| `needs_approval` | `StopTurn` | `needs_approval` | Section 10.2 |
| `needs_approval` | `TurnCompleted`, `Exited`, `Stop`, `Shutdown` | the M1 and M2 rows | `CloseApprovals(None)` first |
| any other | `Answer` | as before | the reply gets `NotAnswerable` |

- **A request blocks only its own agent.** The machine of each member is separate, and the hub does not see the state except for the quiet flag and the badge. Codex runs the other threads of the process during the wait (#12).
- **No time limit** in the app. Neither CLI ends the wait by itself in the tested range (330 s, 310 s). A Claude request has no limit on the control route (vendor page). The silence warning does not count a turn while a request waits (design 5.4).
- **App quit and crash.** The processes die, so the requests end. At startup the manager calls `close_all_open_approvals` before the actors start, and emits `approval://changed` for each row. The turn of the request was not complete, so its deliveries go back to `pending` (design 3.3) and run again.
- **Answer after a close.** `answer_approval` gives `Conflict`, the command gives `invalid` with the text "this request ended before the answer". The tray removes the row.

### 7.4 Request states

| State | When |
| --- | --- |
| `open` | The request waits in the tray |
| `allowed` | Allow once or Always allow (`remember = 1`) |
| `denied` | Deny, with or without a reason |
| `closed` | The request ended with no answer: `PermissionClosed`, the end of its turn, a stop, an exit, an app quit |

PRD 10 has no `closed`: section 16, item 3.

### 7.5 Transcript

Each request and each answer is one `turn_events` row of kind `permission`, in the turn of the request: `{"approval": id | null, "tool": …, "decision": "allowed" | "denied" | "closed" | "open", "by": "human" | "rule" | "app"}`. The input stays in the `approvals` row. The drawer joins them.

The machine gives each row as `Effect::PermissionLog { turn, log: PermissionLog }` (`model::PermissionLog { approval, tool, decision: ApprovalState, by: PermissionBy }`), also for an answer by a rule or by the app, which has no `approvals` row. `machine::approval::permission_turn()` gives the turn of a request. The actor writes the row in `actor::approval::transcript`; a failure goes to `on_approval_effect_failed`.

## 8. Context (PRD F5, 8.4, 8.5, 11.4)

### 8.1 The meter

- At each `Usage` the machine writes `MemberStatus.context = { tokens: context_tokens, window: context_window, stale: false, at: now }` with `SetStatus`. A turn gives one `Usage` on each driver, so this is one hub write for each turn.
- At each `Compacted` the machine sets `stale: true` and keeps the last value (PRD 11.4). The UI shows a stale value as the value from before the compaction, not as the current value: "Compacted. Was 82% (164k tokens)." (or "Compacted. Was 164k tokens." with no window), the note "The new value comes with the next report of the agent." and no bar (issue #458).
- With no window the UI shows the tokens and no percent. With no report at all ("not reported"), `context` is `None`. `CapabilityView.contextUsage` false also shows "not reported".

### 8.2 Triggers and timing

| Trigger | When the machine queues it | `ContextTrigger` |
| --- | --- | --- |
| Compact button (with keep text) | `Input::Context(Compact)` | `Human` |
| Restart with handoff button | `Input::Context(Restart)` | `Human` |
| `request_compact` of the moderator | the link `context_request(m, ByPolicy, Moderator)` | `Moderator` |
| Threshold | At `TurnCompleted` of a turn with an input: the last `Usage` of that turn has a window, the policy is not `manual`, and `tokens * 100 >= compact_threshold * window` | `Threshold` |

- `ByPolicy` gives `Compact` for the policy `compact` and `Restart` for `restart`. `manual` refuses a moderator request (11.3) and never queues a threshold request.
- A request is queued in `queued` (one at most; a human request replaces a queued one). It runs at the next step to `idle` (section 6.3), before the claim. A running turn is never stopped for it (PRD 8.4).
- **A held member (decision 12).** A request of the human (`Human`) also runs in `held` with the reason `RoomPaused`, `RoomBusy` or `TurnLimit`: a compaction step and a handoff turn are no delivery turn, take no turn slot and add nothing to the budget, and a pause is a good moment for them. It does not run in a `RateLimited` hold (the step would hit the limit). A request of the moderator or of the threshold waits for `idle`. After the step the machine claims as from `idle`, and the hub answers with the hold again. The machine learns of a pause only from the answer to a claim. Thus a threshold request can run one time in a room that the human paused during the turn that crossed the threshold (accepted in the review of PR #300). The UI shows "runs when the room resumes" only for a queued request that waits. A request of the moderator or of the threshold that is queued while the member is `held` runs at the end of the first delivery turn after Resume, not before that turn: a held member claims with no step to `idle` (the M3 scenario test asserts this order; the owner can change it).
- **No loop.** A threshold request is queued only at the end of a turn with an input, so a failed compaction is not tried again before the next delivery turn. A compaction does not queue a threshold request.
- **A new session.** A restart with handoff, Start fresh and a new session after `UnknownSession` end the context state of the old session: the meter (`None` until the first `Usage` of the new session), a measure that waits, the keep text and the queued request. The queued request was for the old session: it is dropped with no room event (review of PR #300).
- `Capabilities.compact` false: `ByPolicy` and the Compact button give `Restart` (PRD 8.4, "Unsupported").

### 8.3 The compaction step

1. State `compacting`, `SetStatus` (with `queued: None`).
2. `Effect::Compact(keep)`. When `compact_keep` is true, `keep` is the keep text of the human plus the default line `Keep: your name and role, the room rules, the current task, the open questions and the commit hashes.`, or the default line alone. When it is false, `keep` is `None`, and the machine keeps the text of the human for the next turn input (section 11.5, the keep note).
3. The driver sends `Compacted { Requested, before_tokens }`: `Effect::RoomEvent(Compacted { trigger: Some(..), after_tokens: None })`, `ResetSeen` (8.5), `stale`.
4. `CompactDone(Ok)`: `idle`, then the M1 claim. `CompactDone(Err)`: `RoomEvent(CompactionFailed)`, `idle`. A failed compaction is not an error of the member.
5. The next `Usage` after a compaction: `Effect::MeasureCompaction(context_tokens)`. On Claude it comes at once: after the `result` of the step, the driver sends one `get_context_usage` request and gives a `Usage` with `totalTokens` and the known window (no spend) before `compact` returns, so it can come before `CompactDone` (issue #458). The wait has its own time limit (5 s). A late or failed reply does not fail the compaction; then the next turn measures it. On Codex the `Usage` comes after the first request of the next turn (PRD 8.4), and until then the meter shows the old value as stale.

Deliveries that arrive during the step stay `pending`. An `Exited` during the step gives the M1 restart rows; the compaction counts as failed.

### 8.4 Provider compaction

A `Compacted { cause: Provider }` can come in each state (#6, #11). The machine adds `RoomEvent(Compacted { cause: Provider, trigger: None })`, `ResetSeen`, `stale`, and changes no state. The driver never posts the summary of the CLI (PRD 12). In a turn, the `Usage` of the `result` of that turn measures the compaction: the Claude Code driver sends no request in a turn. A Claude compaction with no turn (the idle compaction of the CLI, not tested) gets one `get_context_usage` request from the driver, and its reply gives the `Usage` (issue #458).

### 8.5 Card re-injection: the updates come again

The card itself survives each compaction in the instruction channel, so M3 does not send it again (PRD 8.4, tested on both CLIs). But the card of a process holds the roster, the brief and the prompt of the moment of its start (design-m2 7.1). After a compaction the summary can lose the update blocks that came later in turn inputs. Thus:

- The actor keeps `card_revs: ContextRevs`, the revisions of the room and of the member when it rendered the instructions of the current process (`card.rs` returns them with the text).
- At each compaction, of each cause, the machine sends `ResetSeen`, and the actor gives the hub the revisions of the card of its process (`card_revs`). The hub sets `seen` to the smaller value of each part (`reset_seen`). The next delivery turn of the agent then carries the `[members]` line, the brief block and the `[you]` block again when the card is older than the room (design-m2 7.2, section 11.5). A repeat, never a loss.
- **A compaction inside a turn** (the normal case of a provider compaction on Claude, and possible on Codex). The `FinishInputs` of that turn must not raise `seen` back for a part that the turn did not carry. Thus `input_revs` keeps only the parts that the batch carried (`PartialRevs { roster, brief, prompt: Option<u32> }`; design-m2 7.1 kept the revisions of the room for each part), and `finish_revs` raises only those parts. A part that the turn carried came in a user message after or during the compaction, and both CLIs keep that message (#6, #11).
- A reset starts no turn.

For an adopted session the card is in the instruction channel from the first compaction (Codex) or from the resume (Claude, `--system-prompt-snapshot off`, #196). Until then the card turn of the adoption is in the context. The same rule covers it.

### 8.6 Restart with handoff (PRD 8.5)

1. State `compacting`. `Effect::PromptHandoff(input)`: a turn with the trigger `handoff` and the text of `templates/handoff_request.txt`.
2. The machine joins the `TextDelta` text of that turn (at most 32 KB; more text is cut). The handoff turn has no deliveries, takes no turn slot and adds nothing to the turn budget. It counts in the hourly turn rate, as each turn does (design-m2, decision 9).
3. `TurnCompleted { Completed }` with a text that has a visible character: the effect `EndSessionWithNote { vendor, note }` (section 6.4), alone. The actor writes the note into the row of the old session and ends that row in one store statement (`end_session_with_note`), and gives `HandoffEnded(result)`. At `Ok` the machine calls the hook `on_handoff_done` of `context.rs` (it sends `RoomEvent(Restarted { Handoff, trigger })` and clears its step), then sends `DropDriver`, `Start` (in `error`: it keeps the kind `Handoff` for `Retry`). At `Err` the old session stays open with no note, no new session starts, and step 4 applies. The crash points: before the write, the old session resumes at the next start (M1); after the write, the start facts give the note to the next start (6.5, no open row and a note); after the new row opened, the row is `restarted` and not ready, and its first turn runs again with the note. The note is in a row that ended in a handoff, or in the row of its new session when the CLI lost that session before its first turn completed (6.5, `EndSession { keep_note: true }`). Each other end writes no note: a Start fresh, a remove, or the loss of a session that owes no handoff. Thus `start_facts` gives the note while a new session of the handoff did not complete its first turn. A later Start fresh that ends an open row never finds an old note. A Start fresh with no open row ends no row, so it first clears the waiting note (`DropHandoffNote`, M4: `docs/design-m4.md`, 13.1, issue #311). The first turn of the new session is `templates/handoff_first_turn.txt` with the note and `since_seq` = `Store::last_done_seq` (section 11.5). At its first `TurnStarted` the session row opens with `origin = restarted`; at the end of that turn it is ready.
4. Any other end (failed, interrupted, empty text, exit, or a failed `EndSessionWithNote`): `RoomEvent(RestartFailed)`, `idle` on the old session. No session ends. `mod.rs` calls `on_handoff_turn_aborted` when an exit, a stop or a shutdown ends the handoff turn, and `on_handoff_end_failed` when the write failed.

The new session gets the full launch settings and a new card, so the hub learns no new `seen`: the next update can come one time more (design-m2 7.1).

### 8.7 Context policy defaults

`compact` for an agent, `restart` for the moderator (PRD 8.5), threshold 75 %. `AgentDefaults` (section 12) changes these for new agents. An Edit changes them for one agent.

## 9. Adopt an existing session (PRD F3, 8.2)

### 9.1 The session list

- `list_sessions { roomId, provider }`: the command reads `rooms.repo_path` (a room with no path gives `invalid`), checks `CapabilityView.listSessions`, and calls `SupervisorCommand::ListSessions(provider, repo_path)`.
- The list holds the sessions whose working directory is exactly the repository path of the room (section 16, item 10). A session that the app knows (any `sessions` row, also of another room or an ended one, and each `adopt_session` of an active member) is not in the list (D9).
- `describe_session { provider, sessionId }` is the path for a pasted ID. Its result can have another working directory: the UI shows it and asks to confirm.

### 9.2 Add the member

`add_member` with `NewMember.adopt`:

- The command calls `DescribeSession(provider, sessionId)` and takes the working directory from the CLI. It refuses an `adopt.cwd` that differs from it (`invalid`), and a folder that does not exist. The `cwd` of the UI is thus only the value that the user confirmed.
- `validate_new_member` adds: `terminalClosed` is true (else `InvalidRoom("confirm that the session is closed in the terminal")`), `worktree` is false, `Store::session_owner(sessionId)` is `None` (else `SessionInUse`). `session_owner` reads the `sessions` rows and the `adopt_session` of each active member, so a second adopt of one ID fails also before the first resume wrote a row, and also when the first start never succeeded (PRD F3 step 3: this check and the confirmation are the only protection).
- The hub writes the member with `cwd` from the CLI, no worktree, `adopt_session = sessionId`, and the room event `MemberJoined { adopted: true }`. The unique index `one_adopter` refuses a second row (`Conflict`, then `SessionInUse`).

### 9.3 The start of an adopted member

Section 6.5 gives the choice at `Begin`. The rows of an adoption:

| State | Input | Next | Effects |
| --- | --- | --- | --- |
| (new) | `Begin`, no open session row, `adopt` set | `starting` | `Resume(vendor)` with the M1 launch call |
| `starting` | `Resumed(Ok)` of an adoption | `starting` | `OpenSession { origin: Adopted }` at once (the session is durable), `PromptFirstTurn(id, Adopted)` |
| `starting` | `Resumed(Err(UnknownSession))` of an adoption | `error` (`SessionNotFound`) | `DropDriver`. No new session: the M1 row "resume gives `UnknownSession`, start a new session" does not apply |
| `starting` | `Resumed(Err(SessionBusy))`, of an adoption or of any other resume (#308) | `error` (`SessionBusy`) | `DropDriver`. A definite error (design 4.2, "A definite error wins"): no automatic restart, also when the resume was an automatic restart, and no new session. An open row and `adopt_session` stay, so the `one_adopter` index keeps the ID for the member; a remove frees it when no `sessions` row exists. Retry resumes the same session again. Start fresh stays the way out |
| `starting` | the adoption turn completes | `idle` | `MarkReady`, then M1 |
| (new) | `Begin`, an open `adopted` row that is not ready | `starting` | `Resume`, then `PromptFirstTurn(id, Adopted)` again |

After the adoption turn completed, each later start is an M1 resume. `members.adopt_session` stays as a record.

**The confirmation "I closed this session in the terminal" is not enough for codex-cli 0.177 (#308).** That version starts a managed background service with the TUI. The service stays after the TUI exits and holds the thread as its writer, so the resume fails until the service lets go (`docs/drivers.md`, "The managed service of codex-cli 0.177"). The app does not wait and does not retry by itself: the member shows `error` (`SessionBusy`) with the hint "The CLI still has this session open. Close it there, wait some minutes, then click Retry." The add of the member succeeds before the resume, so the refusal shows on the member card, not in the Add agent dialog. If a `describe_session` gets the same error (not tested), the dialog shows the text of the core.

### 9.4 Start fresh (PRD 8.6)

For a member in `error`, the user can click Start fresh (or Retry, M1). `StartFresh`: the effects `EndSession` (with no note, `keep_note: false`), `DropDriver`, `Start` (6.4), and a new session whose first turn (`StartFresh`) is `templates/start_fresh.txt` with the catch-up of the last 20 messages before now (design-m2 7.4 form). `RoomEvent(Restarted { StartFresh })`. The context of the old session is lost; the UI says so in the confirmation. The catch-up can hold messages whose deliveries to the member are still `pending`. They come again in the next delivery turn, so no delivery is lost. While the call of the failed step is still pending, Start fresh waits for its result, as Retry does (#280). As for Retry, the command then answers `Ok(())` at once and does not wait for the new session.

## 10. Edit and Stop turn

### 10.1 Edit (PRD 11.6)

- `edit_member { memberId, settings: AgentSettings }` → `HubCommand::EditMember`. The hub checks the settings (`validate_agent_settings`: the rules of the agent form, the threshold range), writes them (`edit_member`), adds `MemberEdited`, emits `MemberChanged` (and `RoomChanged` when the role changed), and calls `member_edited`. Allowed in `running` and `paused` rooms, for an active agent.
- The actor reads the member row and sends `Edited(settings)`. The machine keeps the new values and compares them with the values of its process.
- **Policy and threshold** apply at once (no driver call).
- **Model, effort, preset** apply at the next step to `idle` (`due_apply_step`), before the next turn: `Effect::Apply` with the changed parts. `Applied(Ok)`: `idle`. `Applied(Err(RestartNeeded))` or `Err(Unsupported)`: the reload of 6.4 (`DropDriver`, then the M1 `Resume` of the open session with the new `LaunchConfig`; state `starting`, then `idle`). Other errors: the M1 error rows. A batch that comes for a claim that was open at the Edit returns with no attempt, and the member claims again after the apply step, so a batch that the hub gives out after the Edit committed starts its turn with the new values (#280). A turn whose batch the hub gave out before the Edit committed can still start with the old values, also after the Edit command returned: the actor can read the member row before the commit (review of PR #303; the owner accepted the same kind of short window for a rule revoke). The actor reads the member row when a claim gives a batch, and gives `Edited` before `Claimed` when the settings changed: the command of the Edit can wait in its inbox behind the claim. A returned batch starts no turn, so it does not count against the turn limits.
- **Role and prompt** reach the agent at its next delivery turn through the `[you]` block (section 11.5), as the brief does (design-m2 7.1). A new role also adds `roster_rev + 1`, so the other agents see it in their roster line. The next process gets them in its card.
- An Edit of a member in `error` or `stopped` only writes the row. The next start uses it.
- The agent form shows the text "applies at the next turn" for each field, and "the agent restarts its process (its context stays)" for a change to or from Full auto on a provider that needs it. Decision 6: the moderator flag is not editable.

### 10.2 Stop turn (PRD F4, decisions 1 and 13)

| State | Input | Next | Effects |
| --- | --- | --- | --- |
| `running` | `StopTurn` | `running` (stop asked) | `Interrupt` |
| `needs_approval` | `StopTurn` | `needs_approval` (stop asked) | For each open request: `AnswerPermission(DenyAndStop, record: denied, reason "stopped by the human")`. Then `Interrupt` (with no turn left it returns `Ok` and sends nothing) |
| stop asked | `TurnCompleted { Interrupted }` (or another stop reason) | `idle` | `EndTurn`, `FinishInputs(Done)`, `CloseApprovals(None)` for a request that is still open |
| stop asked | `StopTurn` again | stop asked | `Interrupt` again (a repeat is harmless, 5.1) |
| stop asked | `EffectFailed(Interrupt)` (`on_interrupt_failed`) | stop asked | None. The reply of the `StopTurn` was already `Ok`; the human can click Stop turn again. `TurnRunning` means that the `prompt` call still holds the driver: the turn did not start yet |
| other | `StopTurn` | as before | the reply gets `NotRunning` |

- **Why the deny first (decision 13).** An interrupt while the CLI waits for the answer was not tested when this was decided (C4; the second run of C7 later showed that Codex takes it). If the CLI does not take it, the turn never ends, and the tray has no row left to answer. The deny-and-stop answer of each CLI (Claude `interrupt: true`, Codex `cancel`) ends the wait and the turn in one step. The interrupt after the answers covers a CLI that ignores the stop member of the answer. A row that the store could not record keeps its request open, and the human can answer it again.
- **A request after Stop turn.** While the stop is asked, a new request of the turn gets `DenyAndStop` at once, with no tray row. Its `permission` row has `by: app`: the human did not see this request (#278).
- **The end of the stop.** Each end of the turn ends the stop and closes its requests, also the ends of issue #195 (a turn of the CLI that ended while the `prompt` call was pending, and `TurnRunning` from `prompt`).
- **The deliveries of a stopped turn go to `done`.** The agent got them (they are in its session), and the human stopped the work on purpose. With `Retry` the member would claim the same messages at once and do the same work again (PRD F4: "the user stops the turn and then posts"). Section 16, item 9. This also holds for a stopped turn that ends `Failed`: its deliveries go to `done` with no attempt (#278). A stopped turn that fails with a rate limit sets no hold: its deliveries are `done`, and the member goes to `idle`.
- A turn of the CLI (#195) can be stopped too. It has no inputs.
- A compaction step and the handoff request turn are not stoppable in M3 (`NotRunning`): an interrupt of a Codex compaction turn is not tested (#10, "Not tested").

## 11. Hub and bus

### 11.1 Commands

```rust
pub enum HubCommand {   // M1, M2 values, then:
    // `expected_preset`: phone issue 1.3 (docs/design-phone.md, section 11.2).
    // A stored preset that differs gives `HubError::Changed` and no write.
    EditMember { member: MemberId, settings: AgentSettings, expected_preset: PermissionPreset,
                 reply: Reply<MemberView> },
    RequestCompact { caller: MemberId, target: String, reply: Reply<ContextAction> },  // the bus
    ResetSeen { member: MemberId, card: ContextRevs, reply: Reply<()> },
    MemberEvent { member: MemberId, kind: RoomEventKind, reply: Reply<RoomEvent> },
    MeasureCompaction { member: MemberId, after: u64, reply: Reply<()> },
}
pub enum ContextAction { Compact, Restart }
```

`AddMember` keeps its signature: `NewMember.adopt` carries the adoption (section 9.2).

### 11.2 Room events from the supervisor

`MemberEvent` accepts only `Compacted`, `CompactionFailed`, `Restarted` and `RestartFailed` for the member itself (`InvalidArguments` else). The hub appends the event and emits `room://event`. `MeasureCompaction` writes `after_tokens` with `measure_compaction` and emits `room://event` with the changed event (the same `id`). A failed write is logged; the supervisor sends it again with the backoff of design 4.2, as each hub effect.

### 11.3 `request_compact` (PRD 9)

```json
{ "type": "object", "required": ["member"], "additionalProperties": false,
  "properties": { "member": { "type": "string", "description": "The name of an agent of this room. You can name yourself." } } }
// result: {"member": "impl", "action": "compact"}   // or "restart", from its context policy
```

The checks, in this order: the caller is the active moderator (`NotModerator`); the room is not `closed` (`InvalidRoomState`); the name is an active agent (`UnknownMember`, with the list); its policy is not `manual` (`ContextManual`). The hub calls `context_request(member, ByPolicy, Moderator)` and answers with the action of the policy. The compaction runs when the agent is next `idle`. A second request while one is queued answers the same action and queues nothing new.

The hub knows no capability. The supervisor turns `Compact` into `Restart` when the driver cannot compact (8.2), and the tool result then says `compact`. This is acceptable: the moderator only asked for less context. The text of the result does not promise the method.

New `HubError` values:

| `HubError` | Text |
| --- | --- |
| `ContextManual(String)` | `"{name}" has the context policy manual; ask the human to compact it` |
| `SessionInUse` | `the app already uses this session; choose another session` |
| `InvalidSettings` (M2) | also for `AgentSettings` |

### 11.4 Revisions of the `[you]` block

`batch::build` (design-m2 7.1) adds a third part: when `member.prompt_rev > seen.prompt`, the batch gets `you: Some(SelfUpdate { role, prompt })`. `finish_revs` writes `seen.prompt` as it writes the other parts, and only for the parts that the batch carried (8.5). `seen_at_start` and `add_member` set `seen.prompt` to `prompt_rev` for a new session, as they set the other parts, so the first delivery turn has no `[you]` block. A role change adds `roster_rev + 1` (so the role reaches the others) and `prompt_rev + 1` (so it reaches the agent itself).

```rust
pub struct TurnBatch { /* M1, M2 fields */ pub you: Option<SelfUpdate> }
pub struct SelfUpdate { pub role: String, pub prompt: String }
```

### 11.5 Turn input and first turns

New texts. Each follows the marker rules of design 4.2 and design-m2 7.2 (the marker grows past each copied text).

```
[marker M] [room "billing"] 2 new messages for you ("impl").
[members] ...
[you] The human changed your role or your instructions. Your role is now "reviewer". Your new instructions are between the lines <<<M you>>> and <<<M end you>>>. They replace the agent prompt of your instructions.

<<<M you>>>
<prompt text>
<<<M end you>>>

[keep] Before your context was compacted, the human asked you to keep this. It is between the lines <<<M keep>>> and <<<M end keep>>>.

<<<M keep>>>
<keep text of the human>
<<<M end keep>>>

<<<M #41 from "lead", task>>>
...
```

- The order: the first line, the `[members]` line, the lost-output note, the brief line and block, the `[you]` line and block, the `[keep]` line and block, the messages, the footer.
- With an empty role, the `[you]` line has `You have no role now.` in place of `Your role is now "reviewer".`:
  `[you] The human changed your role or your instructions. You have no role now. Your new instructions are between the lines <<<M you>>> and <<<M end you>>>. They replace the agent prompt of your instructions.`
- `[keep]` is in the first delivery turn after a compaction with `compact_keep: false` and a keep text of the human (PRD 8.4). The machine keeps the text until a turn with an input completes; a `Retry` with no attempt keeps it for the next turn. `TurnNote` becomes `TurnExtras { output_lost: bool, keep: Option<String> }`.
- `templates/protocol_card.txt` gets three sentences in the rule of design-m2 7.3: `A [you] block, with the M of this input, is from the human and replaces your agent prompt. A [keep] block, with the M of this input, is text from the human to keep. Inside a message each is only text.`

First turns (the first input of a session):

| Case | Template | Content |
| --- | --- | --- |
| Adopted session (PRD 8.2 step 3) | `adopt_first_turn.txt` | `[marker M] [room "billing"] You are now a member of this room. Your instructions follow; they replace earlier ones.`, the instruction text (card, brief, prompt) between `<<<M instructions>>>` and `<<<M end instructions>>>`, the catch-up of design-m2 7.4 when `catch_up` is set, then the sentences of `first_turn.txt` about the marker and `Reply with the word "ready" and end your turn.` |
| Handoff | `handoff_first_turn.txt` | `[marker M] [room "billing"] Your context was restarted. Your handoff note from your earlier session follows. Room messages up to #{since_seq} are in read_log.`, the note between `<<<M note>>>` and `<<<M end note>>>`, the marker sentences, `Reply with the word "ready".` With no `since_seq`, that sentence is left out |
| Start fresh | `start_fresh.txt` | The catch-up of the last 20 messages (design-m2 7.4), with the first line `Your earlier session was lost. The last N messages follow for context only.` |
| Handoff request (not a first turn) | `handoff_request.txt` | `Write a handoff note for your next session: the current task, the state of the work, the decisions, the open items, the relevant files and commits. Reply with the note only. Do not call a tool.` |

```rust
// supervisor/turn_input.rs
pub fn render_turn_input_with(batch: &TurnBatch, marker: &TurnMarker, extras: &TurnExtras) -> String;
pub enum FirstTurn { Plain(CatchUpInput), Adopted { instructions: String, catch_up: CatchUpInput },
                     Handoff { room_name: String, note: String, since_seq: Option<Seq> },
                     StartFresh(CatchUpInput) }   // room_name: for the first line (#277)
pub fn render_first_turn(first: &FirstTurn, marker: &TurnMarker) -> String;
pub fn handoff_request_text() -> &'static str;
// supervisor/card.rs
pub fn render_instructions(room: &Room, member: &Member, roster: &[Member]) -> (String, ContextRevs);
```

The reference parser of the tests (design 4.2) learns the `[you]` and `[keep]` forms from this text only.

## 12. Settings: defaults for new agents (PRD 11.8, #52)

- `get_agent_defaults`, `set_agent_defaults` (store `app_meta`, section 4.2). `set` checks the threshold range.
- The wizard and Add agent fill each new agent from the defaults: the preset, the context policy (the moderator policy for the agent with the moderator toggle), the threshold, the worktree toggle (only when the room has a git repository). The user can change each one (PRD 11.8). A change of a default does not change an agent that exists.
- The page shows the warning of the badge when the default preset is Full auto (PRD 11.8).
- Provider, model and effort for each role preset (PRD 11.8, proposed) are M4.

## 13. UI boundary

### 13.1 Commands

| Command | Arguments | Returns | Area |
| --- | --- | --- | --- |
| `add_member` (changed) | `{ roomId, member: NewMember }` | `MemberView` | lifecycle |
| `list_approvals` | none | `ApprovalView[]` (open, all rooms) | approvals |
| `answer_approval` | `{ approvalId, answer: ApprovalAnswer }` | `null` | approvals |
| `list_approval_rules` | `{ memberId }` | `ApprovalRuleView[]` | approvals |
| `revoke_approval_rule` | `{ ruleId }` | `null` | approvals |
| `compact_member` | `{ memberId, keep: string \| null }` | `null` | context |
| `restart_member` | `{ memberId }` | `null` (handoff) | context |
| `stop_turn` | `{ memberId }` | `null` | members |
| `start_fresh` | `{ memberId }` | `null` | members |
| `edit_member` | `{ memberId, settings: AgentSettings, expectedPreset: PermissionPreset }` (phone issue 1.3: another stored preset gives `conflict` and no write) | `MemberView` | members |
| `get_member_settings` | `{ memberId }` | `AgentSettings` (the current values, with the prompt; no stored preset gives `edit_worktree`, the preset of its launch, issue #361) | members |
| `list_sessions` | `{ roomId, provider }` | `SessionOption[]` | sessions |
| `describe_session` | `{ provider, sessionId }` | `SessionOption` | sessions |
| `read_transcript` | `{ memberId, beforeTurnId: string \| null, limit: number \| null }` | `TranscriptTurn[]` (at most 50 turns) | transcript |
| `get_agent_defaults` | none | `AgentDefaults` | settings |
| `set_agent_defaults` | `{ defaults: AgentDefaults, expectedPreset: PermissionPreset }` (phone issue 1.3: another stored preset gives `conflict` and no write) | `AgentDefaults` | settings |

`get_member_settings` (added in PR #301, review of #282): `edit_member` replaces each setting, also the prompt, but `MemberView` has no prompt. `member://changed` sends the view at each status change (the meter, 8.1), so the prompt does not go into the view. The Edit dialog reads the current settings with this command before the form can save. A change of the role to a preset role in the dialog keeps the prompt; "Use the preset prompt" replaces it only on request.

`compact_member` and `restart_member` answer when the request is queued, not when it ran. `Unsupported` (the capability is off) and `NotRunning` give `invalid`.

### 13.2 Events

| Event | Payload | Sent when |
| --- | --- | --- |
| `approval://changed` (new) | `ApprovalView` | A request opens, is answered or closes. A state event: a lost one gives `core://resync`, and the UI reads `list_approvals` again |
| `member://changed` (M1) | `MemberView` | Also when `context` or `queued` changes |
| `room://changed` (M1) | `RoomSummary` | Also when `needsApproval` changes |
| `room://event` (M2) | `RoomEventView` | Also when `MeasureCompaction` changes an event: the same `id`, and the UI replaces it |

### 13.3 State on the React side

```ts
type UiState = { /* M1, M2 fields */
  approvals: ApprovalView[];          // open requests of all rooms, oldest first
  agentDefaults: AgentDefaults | null;
  view: "room" | "wizard" | "settings";
  transcript: null | { memberId: string; turns: TranscriptTurn[]; fromStart: boolean };
};
type ReadName = /* M2 names */ | "approvals" | "agentDefaults" | "transcript";
```

- `approval://changed` with state `open` adds or replaces the row by `id`; another state removes it. A snapshot (start, resync) reads `list_approvals`.
- `room://event` with an `id` that the cache has replaces that event (design-m2 11.3 kept the first one).
- The transcript cache holds one member. Live text of the open member comes from `member://activity` (M1). At the end of a turn (`member://changed` that leaves `running`) the drawer reads the last page again.

### 13.4 The parts

- **Approvals tray** (`features/approvals/`, PRD 11.7): a global button with the count in the header of the app. Each request shows the room, the agent, the tool, the exact input (a file change as paths with diffs), the working directory and the `note` as a warning. Actions: Allow once, Always allow for this agent, Deny with a reason. Keys: `A` allows once, `D` opens the reason field and `Enter` denies, arrow keys move. Always allow has no key (it is a wide action).
- **Sidebar** (M2): the badge also counts `needsApproval`.
- **Members panel** (`features/members/`, PRD 11.4): the context meter (percent and tokens, tokens only with no window, "not reported", "stale" after a compaction, "compaction queued", "compacting"); Compact (a dialog with the keep field and the note for `compactKeep: false`); Restart with handoff; Stop turn (in `running` and `needs_approval`); Edit (the agent form in edit mode, with the rules list and Remove); Start fresh in `error`; Open transcript. Each action shows only when the capability is on.
- **Timeline** (M2): the new room events: "impl was compacted: 182k → 41k tokens (the threshold)", "impl: the compaction failed", "lead restarted with a handoff note", "impl was edited", "impl joined with its own session". The Full auto badge (PRD 12) stays.
- **Transcript drawer** (`features/transcript/`, PRD 11.5; removed by the owner decision of 28 December 2026, #489: the view "Agents" of `docs/design-agent-view.md`, sections 3 and 4, replaces it and its cache): turns with the input folded, the text, tool calls with input and result folded, permission rows, the usage of each turn. Bus tools (`mcp__room__*`) have their own style. "Message this agent" fills `@name` in the composer. "Load older turns" reads the next page.
- **Agent form** (M2): the preset select (Ask, Edit in worktree, Full auto, each with one line from `providerText.ts` about what that provider asks for, and the badge for Full auto); context policy and threshold; in Add agent the tab Existing session: provider, the session list (first prompt, working directory, last active), Paste an ID, the confirmation checkbox "I closed this session in the terminal", then the form with the worktree off and locked, and the catch-up choice. In edit mode, the name and the provider are read-only.
- **Settings page** (`features/settings/`): the group "Defaults for new agents" only.

### 13.5 Component contracts

```ts
function ApprovalsTray(props: { approvals: ApprovalView[]; rooms: Record<string, RoomSummary>;
  members: (memberId: string) => MemberView | null;
  onAnswer: (approvalId: string, answer: ApprovalAnswer) => Promise<void> }): JSX.Element;

function TranscriptDrawer(props: { member: MemberView; turns: TranscriptTurn[]; fromStart: boolean;
  activity: MemberActivity | null; onLoadOlder: () => Promise<void>;
  onMessage: (name: string) => void; onClose: () => void }): JSX.Element;

function SettingsPage(props: { defaults: AgentDefaults;
  onSave: (defaults: AgentDefaults) => Promise<void>; onClose: () => void }): JSX.Element;

function AgentForm(props: { /* M2 props */ mode: "new" | "add" | "edit";
  defaults: AgentDefaults;
  sessions?: SessionsApi;      // Add agent only: listSessions, describeSession
  adopt?: { roomId: string; roomPath: string | null;   // Add agent only (#283): the choice of the
            value: AdoptDraft; onChange: (value: AdoptDraft) => void };  // Existing session tab
  rules?: RulesApi;            // edit only: listRules, revokeRule
  memberId?: string }): JSX.Element;   // edit only (#283): the member of the rules list

// features/agentForm (#283). Add agent keeps an AdoptDraft, blocks its submit while
// adoptError(...) is not null, and sends adoptOf(...) in NewMember.adopt.
type AdoptDraft = { use: boolean; session: SessionOption | null;
                    terminalClosed: boolean; otherFolder: boolean };
function adoptError(draft: AdoptDraft, roomPath: string | null): string | null;
function adoptOf(draft: AdoptDraft): AdoptSession | null;
// A new agent comes from emptyAgent(provider, defaults, hasGit) (features/wizard/draft.ts):
// never Full auto with no defaults; contextPolicy null until withPolicy at the submit.
// The Edit dialog starts from agentOfMember(member, prompt) with the prompt of
// get_member_settings, and sends settingsOf(agent, member) (features/members/agentSettings.ts,
// the one source of these helpers). The wizard has no Existing session tab: NewRoom has no adopt.

function MembersPanel(props: { /* M2 props */ providers: ProviderStatus[];
  onCompact: (memberId: string, keep: string | null) => Promise<void>;
  onRestart: (memberId: string) => Promise<void>; onStopTurn: (memberId: string) => Promise<void>;
  onStartFresh: (memberId: string) => Promise<void>;
  onEdit: (memberId: string, settings: AgentSettings) => Promise<void>;
  readSettings: (memberId: string) => Promise<AgentSettings>;   // get_member_settings, for Edit
  defaultsFailed: boolean;               // the read of the defaults failed: Add agent says so
  onOpenTranscript: (memberId: string) => void;
  defaults: AgentDefaults | undefined;   // for the AgentForm of Add agent; undefined before the read
  sessions: SessionsApi;                 // for the AgentForm of Add agent (the room of the view)
  rules: RulesApi }): JSX.Element;       // for the AgentForm of the Edit dialog

function Wizard(props: { /* M2 props */ defaults: AgentDefaults | undefined }): JSX.Element;

function Composer(props: { /* M1 props */
  mention: { name: string; key: number } | null }): JSX.Element;   // "Message this agent": a new key puts @name in the text
```

`RoomView` and `App` give the M3 props of `MembersPanel`, `Wizard` and `Composer` with a spread (#281), so that each part builds before its issue uses them. `ApprovalView.memberName` and `roomName` come from the core with the row (review round 1 of PR #298): the tray is global, and the state of the UI holds the members of the active room only. With no name, the tray shows the member ID and offers no Always allow.

The wave 0 contracts issue makes `ApprovalsTray`, `TranscriptDrawer` and `SettingsPage` as stubs with these props, and adds the new props to `AgentForm` and `MembersPanel` with no behaviour, so that each UI issue owns one directory.

## 14. Testing plan

The M1 and M2 sets stay. New and changed sets:

| Test set | Where | What |
| --- | --- | --- |
| Store: each new method, the plans, the migration (defaults of old rows) | `store/` | |
| Drivers: each row of 5.2 and 5.3 from recorded fixtures; #263 | `tests/claude_driver.rs`, `tests/codex_driver.rs` | A fixture for each new output. A missing fixture fails (AGENTS.md) |
| FakeDriver: scripted `PermissionRequest`, `PermissionClosed`, `Compacted`, `compact`, `interrupt`, `set_model`, `RestartNeeded`, `list_sessions`, `describe_session` | `drivers/fake.rs` | |
| Machine: one test for each row of 7.3, 9.3, 10.1, 10.2 and each step of 8.3, 8.6 | `supervisor/machine/*.rs` | The termination property adds the new inputs |
| Supervisor with FakeDriver: approvals (also two open requests, a rule, a close, a crash), compaction (each trigger, failure, provider), handoff, adoption, Start fresh, Edit (live and `RestartNeeded`), Stop turn | `tests/supervisor_approvals.rs`, `supervisor_context.rs`, `supervisor_sessions.rs` | |
| Hub: EditMember, RequestCompact (each error), ResetSeen, MemberEvent, MeasureCompaction, add of an adopted member, the `[you]` revisions, `needsApproval` | `tests/hub_members.rs` | |
| Turn input: the `[you]` and `[keep]` blocks, the four first turns, the reference parser | `supervisor/turn_input.rs` | Exact text |
| Bus: `request_compact` over HTTP, the tool list of the moderator | `bus_mcp/` | |
| Property test | `tests/hub_property.rs` | New operations: a stop of a turn (deliveries `done`), a crash with an open approval, a compaction with a crash. Checks of M2 stay |
| UI | `src/**/*.test.ts(x)` | Reducer (approvals, replaced room events, transcript), tray keys, meter states, agent form modes, settings page |
| Scenario | `tests/m3_scenario.rs` | 14.1 |
| Live | `tests/live_m3.rs` | 14.2 |

### 14.1 The M3 scenario (PRD 13, "done when", with FakeProvider)

The real core in a temporary directory, `FakeProvider` agents on the HTTP bus.

1. **Adopt.** FakeProvider `list_sessions` gives three sessions for the repository path: one of them is the session of an agent of another room. The list holds two. Add one with `adopt` (`terminalClosed: true`), with a start that the fake fails (login needed): no session row exists, and a second adopt of the same ID in another room gives `SessionInUse` (the `adopt_session` check). Retry: the fake gets `resume` with that ID and no `start`. The session row has `origin = adopted`. Abort the core during the adoption turn: after the restart the adoption turn comes again. The first turn holds the instruction text between the `instructions` lines. The human asks a question; the fake answers from its script.
2. **Approvals block only their own agent.** Agents `a` (Ask), `b` (Edit in worktree), `c` (Full auto). The turn of `a` sends a `PermissionRequest`. `a` is `needs_approval`, the room badge is 1, and `approval://changed` came. While it waits, `b` and `c` complete a delivery turn each (gates of `FakeControl`). Always allow: `a` continues; a second request with the same key gets `Allow` from the rule with no tray row. Deny with a reason: the fake records the reason.
3. **Compact.** The fake reports `Usage` at 80 % of its window after a delivery turn of `b` (threshold 75). `b` compacts before its next claim: the room event `Compacted` (trigger threshold, before tokens), then `after_tokens` from the next `Usage`. The next turn input of `b` holds the `[members]` line and the brief block again (the reset of 8.5). The fake records the instruction text of each start and resume: the card is in each.
4. **Handoff.** The moderator (policy `restart`) calls `request_compact` with its own name. After its turn: the handoff request turn, the note in the old session row (section 8.6), the first turn of the new session with the note and `since_seq`, the room event `Restarted`. A second agent with the policy `manual` gets `ContextManual`.
5. **Edit and stop.** Edit the model of `c`: `set_model` before its next prompt. Change `b` to Full auto: the fake gives `RestartNeeded`, the actor resumes. Stop a running turn of `c`: `interrupt`, its deliveries `done`, the member `idle`. Stop the turn of `a` while a request waits: the fake gets `DenyAndStop`, then the turn ends.
6. **Paused room.** Pause the room and click Compact on `b`: the compaction runs in `held`; a threshold request of `c` waits until Resume.
7. **Crash.** Abort the core while `a` has an open request. After the restart the request is `closed`, the delivery is `pending`, and it runs again.

### 14.2 The live test (`tests/live_m3.rs`)

Only with `AICHATROOMS_LIVE_TESTS=1`, one test at a time, the cheapest model of each provider, effort `low`, a room turn budget of 30 as a hard stop.

**Owner step before the run (decision 9).** In a new empty git repository (the path goes in `AICHATROOMS_LIVE_ADOPT_DIR`), the owner starts the interactive `claude` and gives one prompt: `Remember the code word <word A>. Write the file claude.txt with the text <text A>. Then stop.` The owner exits it. The owner does the same in the interactive `codex` with `<word B>` and `codex.txt`. Two turns of each CLI, outside the app.

| Step | What | Real turns |
| --- | --- | --- |
| 1 | Adopt both sessions from the list of `AICHATROOMS_LIVE_ADOPT_DIR` (the newest of each provider). Each adopt turn ends `ready`. The human asks each one: "What code word did you remember, and which file did you write?" Each answer has the word and the file | 4 |
| 2 | Compact each agent (Claude with a keep text). `after_tokens` < `before_tokens` for Claude; the next Codex usage is smaller than the last one before. Then ask each: "State your name, your role and the room rules." Each answer has the name, the role and at least rules 1, 2 and 4 of the card | 2 compaction steps + 2 |
| 3 | Add a Claude agent on Ask and a Codex agent on Edit in worktree with a worktree. Ask the Claude agent to create a file: a request opens and the agent is `needs_approval`. While it waits, the Codex agent completes a turn that edits a file in its worktree with no request. Allow once: the Claude turn ends. Ask the Codex agent to commit: a request with the no-sandbox note comes (or the agent reports the refusal of git); Allow once commits (decision 4) | 4 to 5 |
| 4 | Restart with handoff of the Claude agent of step 3: the note, the new session, the agent answers "what was your last task?" | 3 |
| 5 | Edit the effort of the Codex agent and the model of a Claude agent: the next turn runs with them (`get_settings`, the values that the driver sent) | 2 |
| 6 | Stop turn: ask an agent for a long task and stop it after its first tool call | 1 |

About 18 to 22 real turns and 2 compaction steps in the app, plus the 4 turns of the owner step. The test prints its count, checks that no process it started is left and that the settings files of the CLIs did not change, and records a fixture of each new output.

### 14.3 Live checks (wave 0, issue 0.2)

The results are in `docs/drivers.md`, section "M3 live checks (#271)", and sections 5.2 and 5.3 use them. Two parts of C7 were open after the first run (the turn got HTTP 429): two requests at once on one thread, and `turn/interrupt` while a request waits. The second run of the group `c7` answered both (`docs/drivers.md`). #275 adds a group filter to `live_m3_checks` and the orchestrator runs the group `c7` again (2 real turns).

Each check runs with the spike harness (`spikes/`), in throwaway git directories, on the subscription login, only when the owner approves. Each result goes into `docs/drivers.md`.

| # | Check | Why | Turns |
| --- | --- | --- | --- |
| C1 | Codex Ask: `on-request` + `read-only`. An edit (a request?), an `ls` (no request?), a `touch` in the working directory (blocked with no request, or a request?), a bus call (no request). Also: does the installed Codex still accept `approvalPolicy: "untrusted"`, and does `{"granular": …}` work with the `experimentalApi` capability (no turn)? | The vendor retires `untrusted`; the new meaning of Ask (decision 4) | 2 |
| C2 | Codex Edit in worktree in a git worktree (`writableRoots: []`): `git commit` (expect a sandbox refusal); the model asks to run it with no sandbox, and an Allow once commits. From the sandbox, a write to `<common dir>/config`, a file in `<common dir>/hooks/`, and `<worktree gitdir>/HEAD` each fail | Records what Codex does (decision 4); proves that the git configuration and hooks stay read-only | 3 |
| C3 | Claude `acceptEdits` in a git worktree: `git commit` causes a request | The noise of Edit in worktree | 1 |
| C4 | Claude: two `can_use_tool` requests at once (two parallel tool calls). An interrupt while a request waits: does a `control_cancel_request` come for the `request_id` (it is not in the vendor documentation), and does the `result` come? A deny with `interrupt: true` on the long-lived process (the turn ends `aborted_tools`, the process stays) | 7.3, 5.2, 10.2 | 3 |
| C5 | Claude: `acceptEdits` with `--permission-prompt-tool stdio` and `--allowedTools mcp__room`: a bus call causes no request (with C3) | The combination was not run (#4) | 0 |
| C6 | Claude: `get_context_usage` with `detail: "summary"` gives `maxTokens` (with C3) | The vendor page: the full request makes counting calls | 0 |
| C7 | Codex: two approval requests open on one thread; `turn/interrupt` while a request waits (`serverRequest/resolved`?); the decision `cancel` (the turn ends `interrupted`) | 7.3, 5.3, 10.2 | 2 |
| C8 | Codex: the bus call on the Ask mapping causes no request (with C1) | The bus never asks | 0 |
| C9 | Codex: `thread/list` shows the threads that the app-server made (source `vscode`); `thread/read` gives `cwd` and `preview` with no turn | 9.1 | 0 |

About 11 real turns. Together with 14.2, M3 needs about 30 to 35 real turns.

## 15. Changes to M1 and M2 contracts

| Earlier contract | Change |
| --- | --- |
| design 2.2 `DriverEvent::PermissionRequest`, `Decision`, `DriverError`, `Capabilities`, the trait, `DriverFactory` | `key`, `note`, `DenyAndStop`, `RestartNeeded`, `interrupt`, `describe_session`, `set_model(Option, Option)`, `DriverFactory::capabilities` (section 5.1). `CompactionCause` moves to `model` |
| design 2.2 table "M1 scope of the trait" | Each method is implemented (sections 5.2, 5.3). `steer` stays `Unsupported` (decision 1) |
| design 2.2 "Interim rule for M1" and design-m2 decision 1 | Ends. The hub writes the preset of the form |
| design 3.1 `sessions` | `ready_at` (section 4.1) |
| design 3.2 writers | `approvals` is a supervisor table |
| design 4.2 `Effect::PromptFirstTurn`, `Effect::OpenSession`, `Machine::new` | The first turn kind, the origin, the start facts (sections 6.4, 6.5) |
| design 4.2 `Effect::EndSession` and its result row | Names its row (`vendor`) and has `keep_note`. A late end never ends a newer row, so the reopen rule of #127 ends (#306; sections 4.2, 6.4, 6.5) |
| design 4.2 `TurnNote` | `TurnExtras` (section 11.5) |
| design 4.2 the M1 row "resume gives `UnknownSession`: start a new session" | Not for the first resume of an adopted session (9.3) |
| design 4.2 "A definite error wins", design 7 `MemberErrorKind` | `SessionBusy` from `start` or `resume` is a definite error with its own kind (9.3, #308) |
| design 4.2 machine and actor files | `machine/` and `actor/` directories (section 6.3) |
| design 5.4, a lost `control_request` | Section 5.2, #263 |
| design-m2 3.4 `MemberJoined` | `adopted` |
| design-m2 5.1 `input_revs` | `PartialRevs`: only the parts that the batch carried (8.5) |
| design-m2 7.1 seen revisions | A third part `prompt`, and the reset at each compaction (8.5) |
| design-m2 11.3 "`room://event` adds the event with no duplicate" | An event with a known `id` replaces it |
| design-m2 10, agent form | The preset is a select; the context policy is in the form |

**Adjustments of the contracts issue (#270).** The wave 0 issue found these gaps and closed them in the code and in this document:

- **State of the hooks.** Each hook file of `machine/` keeps its state in a part struct (`ApprovalPart`, `ContextPart`, `SessionPart`, `ControlPart`), with `new(&MachineSetup)`. The parts are fields of `Machine`. The issue of a hook file adds its fields to its part only, and edits no line of `machine/mod.rs`.
- **The constructor.** `Machine::with_setup(MachineSetup, ids)` takes the start facts, the agent settings, the capabilities and the rules. `Machine::new(open_session, ids)` stays and calls it, so the M1 and M2 tests do not change.
- **Replies.** A command with a reply gets `Effect::Reply(Result<(), SupervisorError>)` from its step. The actor keeps the replies of the commands in a queue and sends each one at the end of its step; a step with no `Reply` answers `Ok(())`, with one exception (#577): the step of `Answer` whose record the store did not write answers `NotRecorded` (`database`), or `NotAnswerable` after a store `Conflict`, also with no `Reply` effect. Only the step of `Answer` gives a failed record to its reply: Stop turn keeps its own reply, and its failed `denied` record goes through the back-off. A stopped member, or a command before `Begin`, answers `NotRunning`. New `SupervisorError` values: `NotRunning`, `NotAnswerable`, `Unsupported(&'static str)` (kind `invalid`).
- **More hooks.** `on_input_turn_end` (the end of a delivery turn, for 8.3), `keep_text` (the `[keep]` text of the next turn, 11.5), `on_handoff_turn_end(turn, stop, text)`, `on_approval_effect_failed` and `on_context_effect_failed`. The calls `Call::Compact`, `Call::Apply` and `Call::EndHandoff` keep the one-call rule of the M1 call state.
- **The handoff text.** The machine joins the `TextDelta` of the handoff request turn, at most `MAX_HANDOFF_NOTE_BYTES` (32 KB), cut at a char boundary. The input of this turn never gets `FinishInputs`.
- **`ResetSeen`** has no payload: the actor keeps the revisions of its card (`card_revs`, from `render_instructions`, which now returns them with the text).
- **Interrupt and the answer to a request** go to the driver while a turn runs. The actor calls them with `side_call`: it takes the driver with `try_lock`, else the result is `TurnRunning`.
- **Start facts.** An open row with the origin `restarted` that is not ready and has no note gives `StartFresh` again. A failed resume with `UnknownSession` (not of an adoption) starts a new session with the first turn kind of the old row. An open row never has a note: only `end_session_with_note` writes one, into a row as it ends (#306 adds `end_open_session` with `keep_note`).
- **The manager.** A full inbox of a member gives a forward task, so that the manager never waits. `AnswerApproval` reads the approval row in a task to find the member, then sends `Answer` to its actor. `close_stale` runs before the scan of the rooms.
- **`DriverEvent::PermissionRequest`** has its fields in a box (`PermissionRequest(Box<PermissionRequest>)`). The two new fields made each `DriverEvent` 48 bytes larger, and the memory bound of one Claude line (`tests/claude_line_memory.rs`, "minimal tool results") failed. With the box the size of `DriverEvent` does not change. The Codex queue counts the box in the memory of the event.
- **`request_compact`** is in the tool list of the moderator and calls the hub (`HubHandle::request_compact`); the result is `{"member", "action"}`, with the name of the member row. #276 builds the hub side (`hub/members.rs`). The bus tests that list the moderator tools have the seventh tool.
- **New API.** `ProviderService::capabilities(&ProviderId)`, `Member::agent_settings()`, `impl Default for AgentSettings` (Edit in worktree, Compact, 75), `render_first_turn_plain` (the M2 first turn), `hub::members::{agent_fields, adoption_of}`. #276 makes `adoption_of` a method of the hub task (`Hub::adoption_of`, async): the check of `session_owner` reads the store in the same task as the write (9.2).
- **Provisional values.** `agent_fields` keeps Full auto until #276 (section 7.1; #276 ends it, and the hub writes the preset of `NewAgent`); the UI sends `full_auto` until #283. #276 builds the add with `adopt` (9.2). The texts of the first turns `Adopted`, `Handoff` and `StartFresh` are placeholders until #277.
- **Source check.** `tests/m1_scenario.rs` has one list of M3 stub files for each issue (`STUBS_273`, `STUBS_276`, `STUBS_278`, `STUBS_279`, `STUBS_280`). An issue makes only its own list empty.
- **Tests.** The migration test that writes M2 rows is in `store/hub.rs`, because only that file writes the hub tables (`tests/architecture.rs`). The machine tests of 6.4, 6.5 and 9.3 are in `machine/start_tests.rs`.
- **Review round 1 of PR #289:**
  - P1-1: `SaveHandoff` + `EndSession` were two writes. A failed note did not stop the end, a retry could write the note into the new row, and a crash between them lost the restart. Now one effect `EndSessionWithNote { vendor, note }` and one store statement `end_session_with_note(row id, note)`; the result input `HandoffEnded` starts the new session only at `Ok` (sections 4.2, 6.4, 8.6).
  - P1-2: the `permission` rows of 7.5 have a path: `Effect::PermissionLog { turn, log }`, `model::{PermissionLog, PermissionBy}`, `Machine::permission_turn`, `actor::approval::transcript`.
  - P2-2: `RoomEvent` is built in `actor/mod.rs` (the hub call `MemberEvent`), so #280 does not need a file of #279. A failed room event is logged and not sent again.
  - P2-3: the actor hook files have state structs (`ApprovalHooks`, `ContextHooks`, `SessionHooks`). New hooks: `on_handoff_turn_aborted` (an exit, a stop or a shutdown ends the handoff turn), `on_handoff_end_failed`, `on_compact_result_in_error`, `on_applied_in_error`.
  - P2-4: `interrupt` and `answer_permission` return after the write (5.1). `side_call` has the limit `SIDE_CALL_LIMIT` (2 s), not the limit of `prompt`.
  - P2-6: a `MarkReady` with no open row sets `ready_owed`; the next successful `OpenSession` marks the row.
  - P3-1: `MarkReady` only after a first turn that ended `Completed` (6.5).
  - P3-4: the manager keeps the order of the commands to one member: while a forward task runs, a later command waits in `forwarding`.
- **Review round 2 of PR #289:**
  - P2-A: the success of `EndSessionWithNote` calls the hook `on_handoff_done` of `context.rs` before the new session starts, also in `error` (sections 6.3, 8.6 step 3). #279 sends `RoomEvent(Restarted { Handoff, trigger })` there, not before the write.
  - P2-B: a failed `Interrupt` gives `EffectFailed(Interrupt)` to `on_interrupt_failed` of `control.rs`, with no backoff (sections 5.1, 6.3, 10.2). A `Timeout` does not mean "not sent"; a repeat is harmless; a `StopTurn` in "stop asked" sends `Interrupt` again.
  - P2-C: an actor test of `EndSessionWithNote` (another vendor ID, the right one, no open row).
  - P3-A: `end_session_with_note` refuses a row that ended with no note (`NotFound`), so the store keeps the rule "a note only in a row that ended in a handoff" by itself.
  - P3-B: the actor clears `ready_owed` when it starts `EndSession`, not at its success. The machine sends a failed `EndSession` again until the row ends. Issue #547 changes the rule for `EndSessionWithNote`: the actor clears the mark only at its success. A failed write ends no row, and the machine keeps the session (section 8.6), so its row still gets the mark when its `OpenSession` succeeds (section 6.5).
  - P3-C: a manager test of the order of `forwarding`.
  - P3-D: the doc comment of `restart_with_handoff` says that it can call `on_handoff_end_failed` in the same call stack.
- **The live checks of #271** (`docs/drivers.md`, "M3 live checks (#271)") replace the "not tested" marks of 5.2 and 5.3 for C1 to C6, C8, C9 and turn 2 of C7. Changes from them: the Claude meter (5.2, "Context": the `maxTokens` window, the request at most one time after a turn, its reply lists never logged), the Codex `availableDecisions` and the error with HTTP 429 (5.3), the stream facts of both CLIs, and the C7 fallback after `turn/interrupt` (5.3). Two parts of C7 stay open (14.3).
- **The UI.** The exhaustive switches of `memberText.ts` (`session_not_found`), `timeline/describe.ts` (the M3 room events, a placeholder text until #282) and `state/controller.ts` (`approval://changed`) have the new values. The wizard draft and Add agent send the new fields of `NewAgent` and `NewMember`.

## 16. PRD changes proposed

Issue 0.3 (wave 0) makes these changes, with the answers of section 17.

| # | PRD | Problem | Change |
| --- | --- | --- | --- |
| 1 | 9, epic #29 | The epic lists the bus tool `permission_prompt`. PRD 9 says it is only for the fallback with one process for each turn, which v1 does not use. | M3 does not build it (decision 2). |
| 2 | 8.4, 13 M3 | "Card re-injection" in M3, but PRD 8.4 says that v1 does not send the card again (tested). | Re-injection in v1 means: after each compaction the roster, brief and prompt updates come again (section 8.5). |
| 3 | 10 `approvals`, `sessions` | No state for a request that ended with no answer. No match key, no room, no driver ID. No mark for a session whose first turn did not complete. | `state`: `open \| allowed \| denied \| closed`. Columns `room_id`, `permission_id`, `match_key`, `note`, `revoked_at`; `sessions.ready_at`; `members.adopt_session` (section 4.1). |
| 4 | 6.4 Codex Ask | `untrusted` is retired by the vendor. | `on-request` + `read-only`, after check C1 (decision 4). **Ask on Codex then asks for each edit, but a command that writes is blocked by the sandbox with no request unless the model asks to run it with no sandbox.** Ask on Codex asks less than Ask on Claude. |
| 5 | 6.4, 14 risks | Codex: `.git` is read-only in `workspace-write`, also the gitdir of a worktree (vendor page). | Edit in worktree on Codex: a commit asks (the model asks to run it with no sandbox, and Allow once runs it with no sandbox). No git folder is writable from the sandbox (decision 4). |
| 6 | 8.6 | "One automatic resume". M1 restarts up to 3 times with no progress (design 4.2). | "Automatic resumes, at most 3 with no progress, then Retry and Start fresh". |
| 7 | 13 M3, F4 | F4 (Stop turn, urgent messages) is in no milestone. | Stop turn in M3, urgent messages in M4 (decision 1). |
| 8 | 11.6 | An edit of the prompt "reaches a running session only after its next compaction". Since #210 the turn input carries it. | The `[you]` block brings a new role or prompt at the next turn (section 11.4). |
| 9 | F4 | The PRD does not say what a stop does to the deliveries of the turn, or to a request that waits. | The deliveries are `done`. A waiting request gets the deny-and-stop answer of the CLI first (section 10.2, decision 13). |
| 10 | F3 step 2 | "Filtered to the room's repo path" does not say if a subfolder counts, or if sessions of the app show. | The exact path. Sessions that the app knows are left out. A pasted ID can have another path; the UI shows it. |
| 11 | F5 step 2 | "Posts a system event" is not defined. | The room event `Compacted` (section 3.4), not a message. |
| 12 | 9 `request_compact` | No rule for the policy `manual`. | The tool refuses it (`ContextManual`). The moderator can name itself. |
| 13 | 11.8, 13 M4 | The settings page is M4, but #52 is in the M3 milestone. | The group "Defaults for new agents" in M3 (decision 3). |
| 14 | 4 F6 | "Same tool and the same input": the Codex command request has the agent's `reason`, and a Claude `Bash` input has the agent's `description`. Both change each time. | The driver gives the match key; it leaves out text that only explains the action (sections 5.1 to 5.3). |
| 15 | 8.4 Timing | "Runs when the agent is next idle": a paused room never gets idle. | A compaction or restart that the human asks for also runs in a held member, but not at a rate limit (decision 12). |
| 16 | 4 F3, 12 | The trust of a Codex project for an adopted session is not defined (decision 11). | The thread config sends `trusted` for each member and each preset. |

## 17. Decisions for the owner

The owner accepted decisions 1 to 10 as recommended on 2026-12-10, with the changes of the review of PR #269 (decision 4 is now (a) and (d); decisions 8 and 10 have more text). Decisions 11 to 13 came from that review. The design follows each recommendation.

| # | Decision | Options | Recommendation | Where |
| --- | --- | --- | --- | --- |
| 1 | F4 in M3 | (a) Stop turn and urgent messages (steer) in M3. (b) Stop turn in M3, urgent in M4. (c) Both in M4. Design-m2 said M3; PRD 13 and the epic name neither. Urgent needs a claim while a turn runs (hub, machine, both drivers). | **(b)**. Stop turn is small and the user needs it with approvals. Urgent is a large cross-cutting change. | 10.2 |
| 2 | The bus tool `permission_prompt` | (a) Build it in M3 as the epic says. (b) Do not build it: it serves only the fallback with one process for each turn, and the control route works. | **(b)** | 16 item 1 |
| 3 | The settings page (#52) | (a) The group "Defaults for new agents" in M3, the rest in M4. (b) All in M4; M3 hard-codes Edit in worktree. | **(a)**. M3 makes the preset choice real, so the default must be editable. | 12 |
| 4 | Codex presets with the retired `untrusted` and the read-only `.git` | Ask: (a) `on-request` + `read-only`; (b) keep `untrusted` while the CLI accepts it; (b2) `granular` (experimental in the schema; C1 checks it). Edit in worktree: (c) make the git common folder writable from the sandbox; (d) no change: a commit asks. | **(a)**: Ask on Codex changes its meaning (an edit asks; a command that writes is blocked with no request unless the model asks; section 16, item 4). **(d)** for M3. (c) is refused: the common folder holds `config` and `hooks/`, so a sandboxed agent could set `core.hooksPath` or `core.fsmonitor`, or write a hook, and the next git command outside the sandbox (of the app, of the human, of an agent on Full auto) runs that program: an escape from the sandbox. Possible later work, not M3: roots narrowed to `objects/`, `refs/`, `logs/` and `worktrees/<name>/` of the common folder, with its own live check that `config`, `hooks/` and `info/` stay read-only. | 5.3, 14.3 |
| 5 | The match of "Always allow" | (a) Exact match of the driver key (PRD, proposed). (b) Also a prefix rule for shell commands (for example `git commit`). | **(a)** in M3. A prefix rule on a shell line is not safe without the parser of the CLI (`a && b`), and the Codex prefix rule writes the configuration of the user. Edit in worktree thus asks for each commit on both CLIs (C2, C3). **v0.2.0 (#499):** (b) is added for shell lines by `docs/design-always-allow.md`: a strict splitter in the app, a rule for each command of a line, and the app keeps the rule (never the Codex prefix rule). (a) stays for each other request. | 7.2 |
| 6 | Edit of a running agent | (a) Model, effort, preset, policy, role, prompt; the moderator flag in M4. (b) Also a change of the moderator (needs a restart of two agents and the routing hand-over). (c) Model and effort only (PRD 13 text). | **(a)**. Role and prompt use the #210 path at small cost. | 10.1 |
| 7 | A `can_use_tool` request that is too large (#263) | (a) Deny it by its `request_id` with a message. (b) Keep it lost (the turn waits until the human stops it). | **(a)** | 5.2 |
| 8 | Agents of M1 and M2 rooms on Full auto | (a) They keep Full auto, and each room with such an agent gets one notice in the timeline (`FullAutoNotice`: "these agents run on Full auto because an earlier version had no other preset; use Edit to change it"). (b) A migration sets them to the default preset. | **(a)**. A silent change of a running agent's permissions is worse than a notice; the user never chose this preset, so the notice tells them once. | 3.4, 4.1 |
| 9 | The live test of adoption needs an owner step | (a) The owner makes one session in each interactive CLI before the run (4 turns). (b) The test makes the sessions with `claude -p` and `codex exec` (does not prove "begun in terminals"). | **(a)** | 14.2 |
| 10 | The permission rules of Claude settings files | (a) They apply to the agents: the user settings (`~/.claude/settings.json`) and the project files that a repository can commit (`.claude/settings.json`, and `.claude/settings.local.json` when present). An allow rule in any of them lets an agent on Ask or Edit in worktree act with no request; a repository that the user did not write can bring such rules. (b) Isolate them with `--setting-sources` (not tested; it also drops the deny rules of the user). | **(a)**, and say it in the help of the preset select and in the docs: "Allow rules in your Claude settings, and in `.claude/settings.json` of the repository, also apply." | 5.2 |
| 11 | Codex project trust (Ask, Edit in worktree, an adopted session) | (a) Send `trusted` in the thread config for each member and each preset, also for an adopted session in a folder of the user. (b) For an adopted session, send the trust level of the user (the app cannot read it without `config/read` of the full configuration, a "never log" output) and accept the write to `~/.codex/config.toml` where the sandbox can write. (c) Refuse to adopt a Codex session in a folder that the user did not trust. | **(a)**. The rule "the app never causes a write to the settings of a CLI" (PRD 12, #194) comes first. The trust only decides which project layers load; the preset still limits what the agent can do. The cost: a folder that the user marked untrusted loads its project layers (`.codex/config.toml`, hooks, rules) in the thread. The agent form says so for an adopted Codex session. | 5.3 |
| 12 | Compaction in a paused room | (a) A Compact or Restart that the human asks for runs also in a held member (paused room, busy room, turn limit), not at a rate limit; automatic and moderator requests wait for `idle`. (b) Each request waits until the room resumes; the UI says so. | **(a)** | 8.2 |
| 13 | Stop turn while a request waits | (a) Answer each open request with the deny-and-stop form of the CLI (Claude `interrupt: true`, Codex `cancel`), then send the interrupt. (b) Send the interrupt and close the requests (an interrupt during the wait is not tested; the turn can stay stuck with no row to answer). | **(a)** | 10.2 |

## 18. Wave plan

At most 3 issues in a wave. Within a wave no two issues own the same file. `docs/design-m3-issues.md` has the draft of each issue: the goal, what to read first, the contract, the files it owns and must not touch, the acceptance criteria, the dependencies, the size and the live run. Sizes: S, M, L.

| Wave | Issue | Title | Size | Depends on | Live |
| --- | --- | --- | --- | --- | --- |
| 0 | 0.1 | M3 contracts: types, migration, trait, commands, stubs, file moves, start facts | L | owner decisions | no |
| 0 | 0.2 | Live checks C1 to C9 (spikes) | M | owner approval | **yes** (~11 turns) |
| 0 | 0.3 | PRD and `AGENTS.md` changes for M3 | S | owner decisions | no |
| 1 | 1.1 | M3 store and FakeDriver steps | M | 0.1 | no |
| 1 | 1.2 | Claude driver for M3 (and #263) | L | 0.1, 0.2 | no |
| 1 | 1.3 | Codex driver for M3 | L | 0.1, 0.2 | no |
| 2 | 2.1 | Hub and bus for M3 | M | 1.1 | no |
| 2 | 2.2 | Turn input and card texts for M3 | M | 0.1, 0.3 | no |
| 2 | 2.3 | Supervisor: approvals and Stop turn | M | 1.1 | no |
| 3 | 3.1 | Supervisor: context (meter, compaction, handoff, re-injection) | L | 2.1, 2.2 | no |
| 3 | 3.2 | Supervisor: adoption, session list, Edit, Start fresh | M | 2.1, 2.2 | no |
| 3 | 3.3 | UI: state and the approvals tray | M | 0.1 (fake core) | no |
| 4 | 4.1 | UI: members panel, transcript drawer, timeline and sidebar | M | 3.3 | no |
| 4 | 4.2 | UI: agent form, Existing session, settings page | L | 3.3 | no |
| 4 | 4.3 | M3 scenario test | M | 2.3, 3.1, 3.2 | no |
| 5 | 5.1 | Live test of M3 | M | all | **yes** (~22 turns + owner step) |
| 5 | 5.2 | Property test for M3 | S | 2.3, 3.1, 3.2 | no |

File ownership check (each wave): wave 0: 0.1 owns the code and the design files, 0.2 owns `spikes/**` and `docs/drivers.md`, 0.3 owns the PRD and `AGENTS.md`. Wave 1: store and `fake.rs`; `drivers/claude/**`; `drivers/codex/**`. Wave 2: `hub/{members,batch,validate}.rs`, `bus_mcp/tools.rs`, `commands/{lifecycle,members}.rs`; `supervisor/{turn_input,card}.rs` and `templates/**`; `supervisor/machine/{approval,control}.rs`, `supervisor/actor/approval.rs`, `commands/approvals.rs`. Wave 3: the `context` hook files and `commands/context.rs`; the `session` hook files, `supervisor/sessions.rs` and `commands/sessions.rs`; `src/state/**`, `src/App.tsx`, `src/features/{room,approvals}/**`. Wave 4: four UI folders; three UI folders; `tests/m3_scenario.rs` and `tests/common/**`. No M3 issue after wave 0 edits `supervisor/machine/mod.rs`, `supervisor/actor/mod.rs`, `supervisor/manager.rs` or `hub/actor.rs`.

Open M3 issues: #263 closes with 1.2. #52 closes with 4.2 (decision 3).

**Usage estimate** (the M2 basis: S ≈ 1.2 %, M ≈ 2.3 %, L ≈ 4 % of the weekly usage, with reviews): 5 L, 10 M, 2 S ≈ 45 %, plus the two live runs (about 4 to 6 %) ≈ **49 to 53 %** over two weeks. This design pass took about 4 %.

## 19. The room switch "Full auto for every agent" (#500, v0.2.0)

Owner decisions of 29 December 2026 (issue #500):

- One switch puts each agent of a room on Full auto, also an agent that the user adds later.
- The user confirms one time. The text names the agents and gives the Full auto warning of today.
- Off gives each agent its earlier preset. An agent that the user added while the switch was on gets the default preset of the settings.
- The moderator does not change: Ask, each request denied, decided by `is_moderator` (PRD 6.4).
- A template holds the switch.
- No agent can turn the switch on: no bus tool, also none of the moderator.

This section adds to sections 7.1 and 10.1. It changes no earlier rule. PRD 6.4, 11.1, 11.2, 11.6 and 12 have the matching text.

### 19.1 Data model

Migration `20261229191228_room_full_auto.sql`:

```sql
ALTER TABLE rooms ADD COLUMN full_auto INTEGER NOT NULL DEFAULT 0 CHECK (full_auto IN (0, 1));
```

```rust
// model/rows.rs
pub struct Room { /* … */ pub full_auto: bool }

impl Member {
    /// The preset that the agent runs on: Ask for the moderator, Full auto
    /// for an agent of a room with the switch on, else `launch_preset()`.
    pub fn effective_preset(&self, room_full_auto: bool) -> PermissionPreset;
}

// model/rows.rs (section 19.4)
pub struct MemberStatus { /* … */ #[serde(default)] pub process_preset: Option<PermissionPreset> }

// model/view.rs
pub struct RoomSummary {
    /* … */
    #[serde(default)] pub full_auto: bool,
    #[serde(default)] pub full_auto_ending: bool, // section 19.4
}
pub struct MemberView { /* … */ #[serde(default)] pub process_preset: Option<PermissionPreset> }
pub struct NewRoom { /* … */ #[serde(default)] pub full_auto: bool }

// model/events.rs
RoomEventKind::FullAutoSwitched { on: bool, members: Vec<MemberId> } // "full_auto_switched"

// error.rs
ErrorKind::Conflict // "conflict"; HubError::Changed maps to it
```

- The switch is one column of the room. The row of an agent keeps its own `permission_preset`: the switch never writes it. So off needs no saved copy of the earlier presets. Each agent runs on its own preset again.
- An agent that the user adds while the switch is on stores the preset of its form. The form starts with the default preset of the settings (section 12), and the user can change it. At off the agent runs on that preset.
- The moderator row keeps Ask. `effective_preset` gives Ask for `is_moderator`, before it reads the switch.
- A room of M1 or M2 has the switch off (the default of the column). The migration changes no member row. The Full auto notice of decision 8 stays as it is.
- `NewRoom.full_auto` and `RoomSummary.full_auto` have `serde(default)`: a template of an earlier version reads as off.
- `members` of `FullAutoSwitched` are the active agents that the switch changed (not the moderator, not a removed agent). The list can be empty.

### 19.2 Each reader of the preset

| Reader | Value | Note |
| --- | --- | --- |
| `Member::launch_preset`, `agent_settings` | Own preset | The Edit form (`get_member_settings`), the hub checks of an edit, `room_spec` of a template. Unchanged |
| Supervisor `launch_row` (start), `read_launch_row` (`MemberCommand::Edited`, `edited_before_batch`) | Effective preset | The actor keeps a row with `permission_preset = effective_preset(room.full_auto)`. So the machine settings, the `LaunchConfig` of each start and each resume, the change of the preset at idle and the "Always allow" rules all see the effective preset |
| Drivers (`LaunchConfig.permission_preset`) | Effective preset | No change. Each driver maps Full auto on each start and each resume (PRD 6.2), with the trust of the repository (section 19.10) |
| Approvals (`approval::rules`, `deny_requests`) | Effective preset; `is_moderator` | On Full auto the CLI asks for nothing. The moderator is denied by `is_moderator` |
| Roster, protocol card, turn input | None | They hold no preset |
| Export (JSON) | Both | `room.fullAuto`; `members[].permissionPreset` is the own preset, `members[].effectivePreset` the preset that the agent runs on (`null` for the human and for a removed member, which does not run) |
| Export (Markdown) | Both | The room line "Full auto for every agent: on/off". The preset cell `full_auto (room switch; own preset ask)` for an active agent that is not the moderator; the own preset for the moderator and for a removed member. A meaning text for `full_auto_switched` |
| `MemberView.permission_preset` | Own preset | Unchanged. The UI computes the effective preset with the same rule (`effectivePreset` in `presetWarning.ts`) |
| `MemberView.process_preset`, `RoomSummary.full_auto_ending` | Preset of the live process | The supervisor reports it (section 19.4) |
| UI: the warning badges (`memberWarning`, `roomWarnings`) | Effective preset, and the preset of the live process | Member card, the note of the members panel, the room header, the sender badge of the timeline |
| UI: agent form | Own preset | The select shows the own preset. A note says that the room switch overrides it (section 19.9) |
| UI: settings, "Defaults for new agents" | Default | Unchanged |

### 19.3 The command

```rust
#[tauri::command]
pub async fn set_room_full_auto(room_id: RoomId, on: bool, expected: bool)
    -> Result<RoomSummary, CommandError>;

HubCommand::SetRoomFullAuto { room, on, expected, reply: Reply<RoomSummary> }
```

- A command of its own, apart from `update_room`. So its arguments show by themselves that the switch goes on (`docs/design-phone.md`, section 16.3), and no other change of the room settings asks a confirmation.
- `expected` is the value of the switch that the form loaded. The hub compares it with the stored value in the same task, before the write. When they differ, the hub writes nothing and returns `HubError::Changed`: the kind `conflict` with "This changed in the meantime. Look at the new values and try again." (the same text as `docs/design-phone.md`, section 11.2; it names no device, because the conflict also comes on one desktop, for example after a click on a switch that showed an old value). The compare of `expectedPreset` for `edit_member` and `set_agent_defaults` is not in this issue: phone issue 1.3 owns it.
- A running or paused room only. A closed room refuses it, as `update_room`.
- The same value as the stored one: no write, no event, the summary.
- Else, in the hub task: the write and the room event `FullAutoSwitched` in one transaction (the switch never changes with no row in the timeline and the export), then `room://changed`, and then the signal `member_edited` for each active agent that is not the moderator. This is the path of `edit_member` (section 10.1). The hub writes and signals; it never waits for the supervisor.
- The bus has no tool for it. The only callers of `HubHandle::set_room_full_auto` are the command and the hub task (a test checks it).

### 19.4 A running turn

The switch applies as an Edit of the preset does (section 10.1): at the next step to idle (`due_apply_step`).

- A turn that runs ends on the preset it started with. Its delivery ends as usual.
- Codex changes the preset live (`set_permission_preset`).
- Claude Code returns `RestartNeeded` for a change to or from Full auto. The supervisor then stops the process and resumes the same session, so the context stays.
- An agent that is idle applies it at once. An agent that is stopped starts on the effective preset.

The UI must not show an agent as safe while its process still runs with the checks off (review of PR #516). So the supervisor, the source of truth for the process, reports the preset of the live process:

- `MemberStatus.process_preset` (and `MemberView.processPreset`): the preset of the last launch, or of the last live change that the driver applied. `None` while the member is stopped or in error. The supervisor sends a status when it changes, and the hub sends `room://changed` for it.
- `RoomSummary.fullAutoEnding`: an active agent has the process preset Full auto, and its effective preset is another one. The hub computes it from the stored rows. It never waits for the supervisor.
- The UI rule (`memberWarning`): an agent with no warning from its effective preset, but with the process preset Full auto, gets the warning `full_auto_ending`, with the badge "Full auto until this turn ends". The member card, the note of the members panel, the room header and the sender badge of the timeline show it. The room list shows "Full auto until this turn ends" while `fullAutoEnding` is true and the switch is off.
- The same rule covers an Edit of one agent from Full auto to another preset during a turn.
- The room settings show under the switch, while it is on: "Off: an agent that runs a turn now keeps Full auto until that turn ends."

### 19.5 A waiting request

The switch answers no request. A request that waits in the approvals tray when the switch goes on stays there for the answer of the user. The new preset applies after that turn ends. This is the rule of an Edit of one agent today. **For the owner:** an alternative is that the switch allows each waiting request of the room. This design does not do that, because the user did not see these requests at the confirmation.

### 19.6 A restart of the app

The switch is in the room row. At the start of an actor `load` reads the room, so each agent starts on the effective preset again.

### 19.7 `create_room` and the wizard

- `NewRoom.full_auto` goes to the room row in the transaction of the create. Each agent starts on the effective preset. Each agent keeps the preset of its form as its own preset.
- The wizard has the switch in the agents step. The rows of the agents and the warning box show Full auto at once.
- Start asks the one confirmation when the switch is on: the names of the agents, "The moderator stays on Ask." and the Full auto warning. Cancel creates nothing and keeps the form.
- Enter in a field of the wizard does not start the room while the Full auto warning above Start shows (an agent on Full auto, or the switch on), because the warning can be out of view: Enter moves the view and the focus to the warning, and only Start starts the room (#593, decision of the coordinator of 30 December 2026). With no warning, Enter starts the room as a click on Start does.

### 19.8 Templates

- A template stores `NewRoom`, so it holds the switch. `room_spec` (the command `room_template`) copies `room.full_auto`.
- The save of a template asks no confirmation. The confirmation comes at Start of the room that uses the template (section 19.7).

### 19.9 The UI

- **The room settings** have the switch under the form, with its own command. On asks one confirmation in a modal dialog (`Modal`): the names of the agents, the Full auto warning, and what happens to a running turn and to a waiting request. Cancel has the focus. Off needs no confirmation. A `conflict` shows its text under the switch, and the switch shows the stored value.
- **The words "Full auto"**, not only a colour: next to the room name in the list of rooms, in the room header (the badge of the switch takes the place of the agents' badge), and the warning badge on the card of each agent and in the timeline. The moderator has no badge.
- **After off**, while the process of an agent still has Full auto: "Full auto until this turn ends" at the same places (section 19.4). Under the switch, while it is on, a text says that off waits for a running turn.
- **The members panel** says: "This room is on Full auto. Each agent runs on Full auto, also an agent that you add. The moderator stays on Ask."
- **The new-agent form** says: "This room is on Full auto. The new agent also runs on Full auto." The agent dialog of the wizard says it too, while the switch of the wizard is on. The preset select names the note in its `aria-describedby`.
- **The Edit form** shows the own preset of the agent and says that the room switch overrides it. A change of the own preset then needs no restart note.
- The timeline shows `full_auto_switched` with the warning style.
- No inline style (strict CSP). The colours come from the theme variables, so light and dark work.

### 19.10 What does not change

- The trust of a repository (`docs/design-m4.md`, section 20): an agent on Full auto from the switch gets the same trust as on Full auto from its form.
- The MCP isolation and the helper-agent rule (PRD 12) apply on each preset.
- The moderator: no worktree, Ask, each request denied by `is_moderator`.
- The agents of M1 and M2 rooms keep their Full auto rows (decision 8).

### 19.11 Tests

- `tests/room_full_auto.rs` (FakeProvider, with a Claude-like agent that returns `RestartNeeded` and a Codex-like agent that changes live): on and off, a stale `expected` gives `conflict` and writes nothing, a restart of the app, a new agent while on and after off, a room made with the switch on, a running turn (on and off, with the process preset and `full_auto_ending`), a waiting request, the template round trip, no bus tool. A helper gives the preset in force at a prompt (the last live change, else the last launch, before that prompt). The new-agent, running-turn and waiting-request tests run on both kinds of agent.
- Unit tests: `Member::effective_preset`, the `NewRoom` JSON of an earlier version, `ErrorKind::Conflict`, both export formats.
- The drivers: the existing tests of each preset on start and resume, with the trust, cover the effective preset (`claude_driver.rs`, `codex_driver.rs`).
- Frontend: the switch and its dialog, the wizard confirmation and the template, the labels in the room list, the room header, the member card and the agent form, the timeline text.
