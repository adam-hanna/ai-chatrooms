//! The rules of the notices (`docs/design-m4.md`, section 10): which core
//! event gives a notice, and the merge of the notices of one room and kind.
//!
//! The rules see only a [`Signal`]: the IDs and the states that a rule
//! needs, never a message body, a tool input, a path or a model output.
//! [`decide`] keeps a small state (the last quiet flag of each room, the
//! last state of each member, the open approvals) and gives a
//! [`NoticeDraft`] with IDs only. [`Pending`] merges the drafts of one room
//! and kind for [`WINDOW`]. The notifier (`notifier.rs`) reads the names and
//! the settings, and sends the notice.
//!
//! No provider name in this module (`tests/architecture.rs`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use tokio::time::Instant;

use crate::events::UiEvent;
use crate::model::{
    ApprovalId, ApprovalState, Member, MemberId, MemberState, NotificationSettings, PauseReason,
    Room, RoomEventKind, RoomId, Route,
};

/// The merge window: at most one notice for each room and kind in this
/// time (section 10, "Rules").
pub const WINDOW: Duration = Duration::from_secs(10);

/// The kind of a notice. Each kind has its toggle in
/// [`NotificationSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NoticeKind {
    Approval,
    AgentError,
    Guardrail,
    Quiet,
    ApiKeyRoute,
}

impl NoticeKind {
    /// The toggle of this kind in `settings`.
    pub fn enabled(self, settings: &NotificationSettings) -> bool {
        match self {
            Self::Approval => settings.approval,
            Self::AgentError => settings.agent_error,
            Self::Guardrail => settings.guardrail,
            Self::Quiet => settings.quiet,
            Self::ApiKeyRoute => settings.api_key_route,
        }
    }
}

/// The guardrail of a [`NoticeKind::Guardrail`] notice (PRD 7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Guardrail {
    DepthCap,
    TurnLimit,
    TurnBudget,
    /// M5 (`docs/design-m5.md`, sections 5.5 and 15): the count of messages
    /// that wait for the human (`needs_human`) of a room went from 0 to 1 or
    /// more. One notice for a room, not one for each escalation. Only with
    /// the gate switch on ([`Rules::set_gate`]).
    GateWait,
}

impl Guardrail {
    /// The text of the kind in a notice.
    pub fn label(self) -> &'static str {
        match self {
            Self::DepthCap => "depth cap",
            Self::TurnLimit => "turn limit",
            Self::TurnBudget => "turn budget",
            Self::GateWait => "waits for you",
        }
    }
}

/// The part of a core event that the rules read. It holds IDs and states
/// only, so that no body, input or path reaches the notifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// `approval://changed`.
    Approval {
        id: ApprovalId,
        room: RoomId,
        member: MemberId,
        open: bool,
    },
    /// `member://changed`.
    Member {
        id: MemberId,
        room: RoomId,
        state: MemberState,
    },
    /// `room://changed`. M5: `needs_human` is the count of messages of the
    /// room that wait for the human (`RoomSummary.needs_routing`).
    Room {
        id: RoomId,
        quiet: bool,
        needs_human: u32,
    },
    /// `room://event` of a guardrail.
    Guardrail {
        room: RoomId,
        event: i64,
        guardrail: Guardrail,
        member: Option<MemberId>,
    },
    /// `room://event` `RouteChanged`.
    Route {
        room: RoomId,
        event: i64,
        member: MemberId,
        route: Route,
    },
    /// `room://deleted`.
    RoomDeleted { room: RoomId },
}

impl Signal {
    /// The signal of `event`, or `None` when no rule reads it (for example
    /// `member://activity` and `message://appended`).
    pub fn from_event(event: &UiEvent) -> Option<Self> {
        match event {
            UiEvent::ApprovalChanged(approval) => Some(Self::Approval {
                id: approval.id.clone(),
                room: approval.room_id.clone(),
                member: approval.member_id.clone(),
                open: approval.state == ApprovalState::Open,
            }),
            UiEvent::MemberChanged(member) => Some(Self::Member {
                id: member.id.clone(),
                room: member.room_id.clone(),
                state: member.state,
            }),
            UiEvent::RoomChanged(room) => Some(Self::Room {
                id: room.id.clone(),
                quiet: room.quiet,
                needs_human: room.needs_routing,
            }),
            UiEvent::RoomEvent(view) => {
                let guardrail = |guardrail, member| {
                    Some(Self::Guardrail {
                        room: view.room_id.clone(),
                        event: view.id,
                        guardrail,
                        member,
                    })
                };
                match &view.kind {
                    RoomEventKind::DepthCapped { .. } => guardrail(Guardrail::DepthCap, None),
                    RoomEventKind::TurnLimitHit { member, .. } => {
                        guardrail(Guardrail::TurnLimit, Some(member.clone()))
                    }
                    RoomEventKind::Paused {
                        reason: PauseReason::TurnBudget,
                    } => guardrail(Guardrail::TurnBudget, None),
                    RoomEventKind::RouteChanged { member, route } => Some(Self::Route {
                        room: view.room_id.clone(),
                        event: view.id,
                        member: member.clone(),
                        route: *route,
                    }),
                    _ => None,
                }
            }
            UiEvent::RoomDeleted(deleted) => Some(Self::RoomDeleted {
                room: deleted.room_id.clone(),
            }),
            UiEvent::MessageAppended(_) | UiEvent::Activity(_) | UiEvent::ProvidersChanged(_) => {
                None
            }
        }
    }

    /// The room of the signal.
    pub fn room(&self) -> &RoomId {
        match self {
            Self::Approval { room, .. }
            | Self::Member { room, .. }
            | Self::Guardrail { room, .. }
            | Self::Route { room, .. }
            | Self::RoomDeleted { room } => room,
            Self::Room { id, .. } => id,
        }
    }
}

/// One notice to merge and send: IDs only (section 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeDraft {
    pub room: RoomId,
    pub kind: NoticeKind,
    /// The member of the notice. `None` for a guardrail of the room and for
    /// the quiet notice.
    pub member: Option<MemberId>,
    /// Only for [`NoticeKind::Guardrail`].
    pub guardrail: Option<Guardrail>,
    /// Only for [`NoticeKind::Approval`]: the request.
    pub approval: Option<ApprovalId>,
}

/// The state of the rules.
///
/// The notifier seeds it from the store at the start of the core, before
/// the recovery of the startup ([`Rules::seed_room`],
/// [`Rules::seed_member`]), so that the state of the last run does not give
/// a notice again. The recovery sets each agent of an open room to
/// `starting`, and each actor goes `starting`, then to its state:
///
/// - A seeded member "settles": its `starting` states give no change, and
///   its first other state is compared with the state of the last run. A
///   member that was in `error` and fails again gives no notice; a member
///   that was `idle` and now fails gives one.
/// - The quiet notice needs a `running` member of the room since the room
///   was last quiet: a room gets quiet again after the restart with no
///   work, and gives no notice.
/// - A member that was on the API key is in [`Rules::api_key`].
///
/// A room or member that the rules see for the first time gives no notice
/// for that first state: the hub announces each new room and member before
/// it can change.
#[derive(Debug, Default)]
pub struct Rules {
    /// The last quiet flag of each room.
    quiet: HashMap<RoomId, bool>,
    /// The rooms with a `running` member since the room was last quiet.
    busy: HashSet<RoomId>,
    /// The last state of each member, with its room.
    members: HashMap<MemberId, (RoomId, MemberState)>,
    /// The seeded members that did not reach a state other than `starting`
    /// since the start of the core.
    settling: HashSet<MemberId>,
    /// The open approvals that gave a notice, with their room and member.
    open: HashMap<ApprovalId, (RoomId, MemberId)>,
    /// The members that already gave the API-key notice and did not move
    /// back to the subscription. A repeated `RouteChanged(ApiKey)` (issue
    /// #347: a close and reopen of a room) gives no second notice.
    api_key: HashSet<MemberId>,
    /// The highest room event ID of each room that the rules read. A room
    /// event with a lower or equal ID gives no notice again.
    last_event: HashMap<RoomId, i64>,
    /// M5: the last count of messages of each room that wait for the human.
    needs_human: HashMap<RoomId, u32>,
    /// M5, temporary: the switch of the gate (`docs/design-m5.md`, section
    /// 9.5). With the switch off, a count of `needs_human` (an escalation of
    /// M2 to M4) gives no notice, as in M4. Issue 4.1 removes it.
    gate: bool,
}

impl Rules {
    /// Empty rules.
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored state of a room at the start of the notifier.
    pub fn seed_room(&mut self, room: &Room) {
        self.seed_quiet(room.id.clone(), room.quiet);
    }

    /// M5, temporary: the switch of the gate. The notifier sets it from
    /// [`crate::store::Store::gate`]. Issue 4.1 removes it.
    pub fn set_gate(&mut self, gate: bool) {
        self.gate = gate;
    }

    /// M5: the stored count of messages of a room that wait for the human,
    /// at the start of the notifier. A count above 0 of the last run gives
    /// no notice again.
    pub fn seed_needs_human(&mut self, room: &RoomId, count: u32) {
        self.needs_human.insert(room.clone(), count);
    }

    /// The stored state of a member at the start of the notifier.
    pub fn seed_member(&mut self, member: &Member) {
        self.seed_status(
            member.id.clone(),
            member.room_id.clone(),
            member.status.state,
            member.status.route,
        );
    }

    fn seed_quiet(&mut self, room: RoomId, quiet: bool) {
        self.quiet.insert(room, quiet);
    }

    fn seed_status(
        &mut self,
        member: MemberId,
        room: RoomId,
        state: MemberState,
        route: Option<Route>,
    ) {
        if route == Some(Route::ApiKey) {
            self.api_key.insert(member.clone());
        }
        self.settling.insert(member.clone());
        self.members.insert(member, (room, state));
    }

    /// `true` when the event `id` of `room` is new. It records the ID.
    fn new_event(&mut self, room: &RoomId, id: i64) -> bool {
        let last = self.last_event.entry(room.clone()).or_insert(i64::MIN);
        if id <= *last {
            return false;
        }
        *last = id;
        true
    }

    /// Forgets each state of `room`.
    fn forget_room(&mut self, room: &RoomId) {
        self.quiet.remove(room);
        self.needs_human.remove(room);
        self.busy.remove(room);
        self.last_event.remove(room);
        self.open.retain(|_, (of, _)| of != room);
        let gone: Vec<MemberId> = self
            .members
            .iter()
            .filter(|(_, (of, _))| of == room)
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.members.remove(&id);
            self.settling.remove(&id);
            self.api_key.remove(&id);
        }
    }

    /// Checks `merged` again at the end of its window (the fact can end in
    /// the window): it keeps only the requests that are still open, the
    /// members that are still in `error` or still on the API key, and a
    /// room that is still quiet. `false` when nothing is left: no notice.
    /// A guardrail is an event, not a state, and stays.
    pub fn still_true(&self, merged: &mut Merged) -> bool {
        match merged.kind {
            NoticeKind::Approval => {
                merged.approvals.retain(|id| self.open.contains_key(id));
                merged.count = u32::try_from(merged.approvals.len()).unwrap_or(u32::MAX);
                let mut members: Vec<MemberId> = Vec::new();
                for (_, member) in merged.approvals.iter().filter_map(|id| self.open.get(id)) {
                    if !members.contains(member) && members.len() < MAX_MEMBERS {
                        members.push(member.clone());
                    }
                }
                merged.members = members;
                !merged.approvals.is_empty()
            }
            NoticeKind::AgentError => {
                merged.members.retain(|id| {
                    self.members
                        .get(id)
                        .is_some_and(|(_, state)| *state == MemberState::Error)
                });
                merged.count = u32::try_from(merged.members.len()).unwrap_or(u32::MAX);
                !merged.members.is_empty()
            }
            NoticeKind::ApiKeyRoute => {
                merged.members.retain(|id| self.api_key.contains(id));
                merged.count = u32::try_from(merged.members.len()).unwrap_or(u32::MAX);
                !merged.members.is_empty()
            }
            NoticeKind::Quiet => self.quiet.get(&merged.room) == Some(&true),
            NoticeKind::Guardrail => true,
        }
    }
}

/// The notice of `signal`, or `None`. It updates the state of the rules.
///
/// | Kind | Trigger |
/// | --- | --- |
/// | Approval | an approval that is open and was not open before |
/// | Agent error | a member to `error` from a known other state (after a restart: from the state of the last run) |
/// | Guardrail | a new `DepthCapped`, `TurnLimitHit` or `Paused` (turn budget) |
/// | Room quiet | `quiet` from a known `false` to `true`, after a `running` member |
/// | API key | `RouteChanged` to `ApiKey` of a member not on the key yet |
///
/// The toggles of the settings apply later, at the send
/// ([`NoticeKind::enabled`]): the rules keep their state also for a kind
/// that is off, so that a toggle that goes on gives no old notice.
pub fn decide(rules: &mut Rules, signal: &Signal) -> Option<NoticeDraft> {
    match signal {
        Signal::Approval {
            id,
            room,
            member,
            open,
        } => {
            if !*open {
                rules.open.remove(id);
                return None;
            }
            if rules
                .open
                .insert(id.clone(), (room.clone(), member.clone()))
                .is_some()
            {
                return None;
            }
            Some(NoticeDraft {
                room: room.clone(),
                kind: NoticeKind::Approval,
                member: Some(member.clone()),
                guardrail: None,
                approval: Some(id.clone()),
            })
        }
        Signal::Member { id, room, state } => {
            if *state == MemberState::Running {
                rules.busy.insert(room.clone());
            }
            if rules.settling.contains(id) {
                // The start of the core: `starting` is not a change, and
                // the first other state is compared with the last run.
                if *state == MemberState::Starting {
                    return None;
                }
                rules.settling.remove(id);
            }
            let before = rules
                .members
                .insert(id.clone(), (room.clone(), *state))
                .map(|(_, state)| state);
            let to_error = *state == MemberState::Error
                && before.is_some_and(|before| before != MemberState::Error);
            to_error.then(|| NoticeDraft {
                room: room.clone(),
                kind: NoticeKind::AgentError,
                member: Some(id.clone()),
                guardrail: None,
                approval: None,
            })
        }
        Signal::Room {
            id,
            quiet,
            needs_human,
        } => {
            // M5 (`docs/design-m5.md`, section 5.5): one guardrail notice
            // when the count of messages that wait for the human goes from 0
            // to 1 or more, with the gate switch on. A room that the rules
            // see for the first time gives no notice.
            let waited = rules.needs_human.insert(id.clone(), *needs_human);
            let gate = (rules.gate && *needs_human > 0 && waited == Some(0)).then(|| NoticeDraft {
                room: id.clone(),
                kind: NoticeKind::Guardrail,
                member: None,
                guardrail: Some(Guardrail::GateWait),
                approval: None,
            });
            let before = rules.quiet.insert(id.clone(), *quiet);
            if !*quiet {
                return gate;
            }
            // Quiet after work: a member of the room ran since the room was
            // last quiet.
            let worked = rules.busy.remove(id);
            let quiet = (before == Some(false) && worked).then(|| NoticeDraft {
                room: id.clone(),
                kind: NoticeKind::Quiet,
                member: None,
                guardrail: None,
                approval: None,
            });
            // One signal gives one notice: the gate notice asks the human
            // to act, so it wins.
            gate.or(quiet)
        }
        Signal::Guardrail {
            room,
            event,
            guardrail,
            member,
        } => rules.new_event(room, *event).then(|| NoticeDraft {
            room: room.clone(),
            kind: NoticeKind::Guardrail,
            member: member.clone(),
            guardrail: Some(*guardrail),
            approval: None,
        }),
        Signal::Route {
            room,
            event,
            member,
            route,
        } => {
            if !rules.new_event(room, *event) {
                return None;
            }
            match route {
                Route::Subscription => {
                    rules.api_key.remove(member);
                    None
                }
                Route::ApiKey => rules.api_key.insert(member.clone()).then(|| NoticeDraft {
                    room: room.clone(),
                    kind: NoticeKind::ApiKeyRoute,
                    member: Some(member.clone()),
                    guardrail: None,
                    approval: None,
                }),
            }
        }
        Signal::RoomDeleted { room } => {
            rules.forget_room(room);
            None
        }
    }
}

/// The drafts of one room and kind in one merge window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub room: RoomId,
    pub kind: NoticeKind,
    /// The count of drafts.
    pub count: u32,
    /// The distinct members of the drafts, in the order of arrival.
    pub members: Vec<MemberId>,
    /// The distinct guardrails of the drafts.
    pub guardrails: BTreeSet<Guardrail>,
    /// The requests of an approval notice.
    pub approvals: Vec<ApprovalId>,
    /// The end of the merge window.
    pub due: Instant,
}

/// The merge windows that are open (section 10: at most one notice for
/// each room and kind in [`WINDOW`]; more drafts in that time make one
/// notice with a count).
///
/// The first draft of a room and kind opens a window. Each later draft in
/// the window adds to it. The notice goes at the end of the window, after
/// the read of the names. The next draft opens a new window, so two
/// notices of one room and kind are at least [`WINDOW`] apart.
#[derive(Debug)]
pub struct Pending {
    window: Duration,
    open: HashMap<(RoomId, NoticeKind), Merged>,
}

/// The limit of the distinct members that a merged notice keeps.
const MAX_MEMBERS: usize = 8;

/// The limit of the requests that a merged notice keeps.
const MAX_APPROVALS: usize = 256;

impl Pending {
    /// No open window. `window` is [`WINDOW`] in the app.
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            open: HashMap::new(),
        }
    }

    /// Adds `draft` at `now`.
    pub fn add(&mut self, draft: NoticeDraft, now: Instant) {
        let window = self.window;
        let merged = self
            .open
            .entry((draft.room.clone(), draft.kind))
            .or_insert_with(|| Merged {
                room: draft.room.clone(),
                kind: draft.kind,
                count: 0,
                members: Vec::new(),
                guardrails: BTreeSet::new(),
                approvals: Vec::new(),
                due: now + window,
            });
        merged.count = merged.count.saturating_add(1);
        if let Some(member) = draft.member
            && !merged.members.contains(&member)
            && merged.members.len() < MAX_MEMBERS
        {
            merged.members.push(member);
        }
        merged.guardrails.extend(draft.guardrail);
        if let Some(approval) = draft.approval
            && merged.approvals.len() < MAX_APPROVALS
        {
            merged.approvals.push(approval);
        }
    }

    /// The end of the first open window.
    pub fn next_due(&self) -> Option<Instant> {
        self.open.values().map(|merged| merged.due).min()
    }

    /// Takes each window that ended at `now`, the oldest first.
    pub fn take_due(&mut self, now: Instant) -> Vec<Merged> {
        let keys: Vec<(RoomId, NoticeKind)> = self
            .open
            .iter()
            .filter(|(_, merged)| merged.due <= now)
            .map(|(key, _)| key.clone())
            .collect();
        let mut due: Vec<Merged> = keys
            .into_iter()
            .filter_map(|key| self.open.remove(&key))
            .collect();
        due.sort_by(|a, b| (a.due, &a.room, a.kind).cmp(&(b.due, &b.room, b.kind)));
        due
    }

    /// Puts back a window that could not go yet, with a later end.
    pub fn defer(&mut self, mut merged: Merged, due: Instant) {
        merged.due = due;
        let key = (merged.room.clone(), merged.kind);
        match self.open.get_mut(&key) {
            // A new window opened in the meantime: one notice for both.
            Some(open) => {
                open.count = open.count.saturating_add(merged.count);
                for member in merged.members {
                    if !open.members.contains(&member) && open.members.len() < MAX_MEMBERS {
                        open.members.push(member);
                    }
                }
                open.guardrails.extend(merged.guardrails);
                for approval in merged.approvals {
                    if open.approvals.len() < MAX_APPROVALS {
                        open.approvals.push(approval);
                    }
                }
                open.due = open.due.min(due);
            }
            None => {
                self.open.insert(key, merged);
            }
        }
    }

    /// Drops each window of `room` (a deleted room gives no notice).
    pub fn drop_room(&mut self, room: &RoomId) {
        self.open.retain(|(of, _), _| of != room);
    }

    /// The count of open windows.
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// `true` when no window is open.
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

/// The longest name that a notice shows, in characters.
const MAX_NAME_CHARS: usize = 60;

/// `true` for a character that a notice does not show: the control
/// characters (Cc), the bidi controls, the line and paragraph separators,
/// the zero-width and other format characters (Cf) that can hide or
/// reorder text, the tag characters and the annotation characters. The hub
/// refuses most of them in a new room name (`hub/validate.rs`); the
/// notifier reads stored rows, so it removes them itself.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// A room or member name for a notice: no hidden characters ([`hidden`]),
/// a `"` as `'` (the text quotes each name), at most [`MAX_NAME_CHARS`]
/// characters.
fn shown_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter_map(|c| match c {
            '"' => Some('\''),
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => Some(' '),
            c if hidden(c) => None,
            c => Some(c),
        })
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= MAX_NAME_CHARS {
        return clean.to_owned();
    }
    let mut short: String = clean.chars().take(MAX_NAME_CHARS - 1).collect();
    short.push('…');
    short
}

/// The text of a merged notice (section 10, the table). It holds only the
/// room name, the agent name, a count and the kind: never a body, an input,
/// a path, a model output or a token. `agent` is the name of the one member
/// of the notice, when the text names it.
pub fn text(merged: &Merged, room: &str, agent: Option<&str>) -> String {
    let room = shown_name(room);
    let agent = agent.map(shown_name);
    let members = merged.members.len();
    match merged.kind {
        NoticeKind::Approval => match agent {
            Some(agent) if merged.count == 1 => format!("\"{room}\": \"{agent}\" needs approval"),
            _ => format!("\"{room}\": {} approvals wait", merged.count),
        },
        NoticeKind::AgentError => match agent {
            Some(agent) if members <= 1 => {
                format!("\"{room}\": \"{agent}\" stopped with an error")
            }
            _ => format!("\"{room}\": {members} agents stopped with an error"),
        },
        // M5 (`docs/design-m5.md`, section 15): the notice of the gate alone.
        NoticeKind::Guardrail
            if merged
                .guardrails
                .iter()
                .all(|guardrail| *guardrail == Guardrail::GateWait) =>
        {
            if merged.count == 1 {
                format!("\"{room}\": a message waits for your decision")
            } else {
                format!(
                    "\"{room}\": {} messages wait for your decision",
                    merged.count
                )
            }
        }
        NoticeKind::Guardrail => {
            let kinds: Vec<&str> = merged.guardrails.iter().map(|g| g.label()).collect();
            let kinds = kinds.join(", ");
            if merged.count == 1 {
                format!("\"{room}\": a guardrail held a message ({kinds})")
            } else {
                format!(
                    "\"{room}\": guardrails held {} messages ({kinds})",
                    merged.count
                )
            }
        }
        NoticeKind::Quiet => format!("\"{room}\" is quiet"),
        NoticeKind::ApiKeyRoute => match agent {
            Some(agent) if members <= 1 => {
                format!("\"{room}\": \"{agent}\" now uses your API key")
            }
            _ => format!("\"{room}\": {members} agents now use your API key"),
        },
    }
}

/// The member whose name the text of `merged` shows, or `None` when the
/// text shows a count.
pub fn named_member(merged: &Merged) -> Option<&MemberId> {
    let one = merged.members.len() == 1;
    match merged.kind {
        NoticeKind::Approval if merged.count == 1 && one => merged.members.first(),
        NoticeKind::AgentError | NoticeKind::ApiKeyRoute if one => merged.members.first(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ActivityEvent, ActivityKind, ApprovalView, RoomDeleted, RoomEventView};

    fn room() -> RoomId {
        RoomId::from("r1")
    }

    fn member(id: &str) -> MemberId {
        MemberId::from(id)
    }

    fn approval(id: &str, open: bool) -> Signal {
        Signal::Approval {
            id: ApprovalId::from(id),
            room: room(),
            member: member("m1"),
            open,
        }
    }

    fn state(id: &str, state: MemberState) -> Signal {
        Signal::Member {
            id: member(id),
            room: room(),
            state,
        }
    }

    fn quiet(quiet: bool) -> Signal {
        Signal::Room {
            id: room(),
            quiet,
            needs_human: 0,
        }
    }

    fn waiting(needs_human: u32) -> Signal {
        Signal::Room {
            id: room(),
            quiet: false,
            needs_human,
        }
    }

    /// M5 (`docs/design-m5.md`, section 5.5, "One notification for a
    /// room"): the count of messages that wait for the human going from 0
    /// to 1 or more gives one guardrail notice. More escalations while the
    /// count is above 0 give none. A seeded count above 0 gives none, and a
    /// room seen for the first time gives none.
    #[test]
    fn a_room_gives_one_gate_notice_when_its_count_of_waiting_messages_leaves_0() {
        let mut rules = Rules::new();
        rules.set_gate(true);
        assert_eq!(decide(&mut rules, &waiting(2)), None, "first seen");
        assert_eq!(decide(&mut rules, &waiting(0)), None);
        let notice = decide(&mut rules, &waiting(1)).unwrap();
        assert_eq!(notice.kind, NoticeKind::Guardrail);
        assert_eq!(notice.guardrail, Some(Guardrail::GateWait));
        assert_eq!(notice.member, None);
        assert_eq!(decide(&mut rules, &waiting(2)), None);
        assert_eq!(decide(&mut rules, &waiting(5)), None);
        assert_eq!(decide(&mut rules, &waiting(0)), None);
        assert!(decide(&mut rules, &waiting(3)).is_some());

        let mut seeded = Rules::new();
        seeded.set_gate(true);
        seeded.seed_needs_human(&room(), 1);
        assert_eq!(decide(&mut seeded, &waiting(1)), None);
        assert_eq!(decide(&mut seeded, &waiting(4)), None);
        let mut seeded = Rules::new();
        seeded.set_gate(true);
        seeded.seed_needs_human(&room(), 0);
        assert!(decide(&mut seeded, &waiting(1)).is_some());
        assert_eq!(Guardrail::GateWait.label(), "waits for you");
    }

    /// M5, temporary (`docs/design-m5.md`, section 9.5): with the gate
    /// switch off, an escalation of M2 to M4 gives no gate notice, as in M4.
    #[test]
    fn with_the_switch_off_a_waiting_message_gives_no_gate_notice() {
        let mut rules = Rules::new();
        assert_eq!(decide(&mut rules, &waiting(0)), None);
        assert_eq!(decide(&mut rules, &waiting(1)), None);
        assert_eq!(decide(&mut rules, &waiting(0)), None);
        assert_eq!(decide(&mut rules, &waiting(3)), None);
    }

    /// M5 (`docs/design-m5.md`, section 15): the text of the gate notice.
    #[test]
    fn the_gate_notice_says_that_a_message_waits_for_your_decision() {
        let merged = |kind, count, members: &[&str], guardrails: &[Guardrail]| Merged {
            room: room(),
            kind,
            count,
            members: members.iter().map(|id| member(id)).collect(),
            guardrails: guardrails.iter().copied().collect(),
            approvals: Vec::new(),
            due: Instant::now(),
        };
        let gate = |count| merged(NoticeKind::Guardrail, count, &[], &[Guardrail::GateWait]);
        assert_eq!(
            text(&gate(1), "billing", None),
            "\"billing\": a message waits for your decision"
        );
        assert_eq!(
            text(&gate(2), "billing", None),
            "\"billing\": 2 messages wait for your decision"
        );
        let mixed = merged(
            NoticeKind::Guardrail,
            2,
            &[],
            &[Guardrail::GateWait, Guardrail::DepthCap],
        );
        assert_eq!(
            text(&mixed, "billing", None),
            "\"billing\": guardrails held 2 messages (depth cap, waits for you)"
        );
    }

    fn route(event: i64, id: &str, route: Route) -> Signal {
        Signal::Route {
            room: room(),
            event,
            member: member(id),
            route,
        }
    }

    fn guardrail(event: i64, guardrail: Guardrail) -> Signal {
        Signal::Guardrail {
            room: room(),
            event,
            guardrail,
            member: None,
        }
    }

    fn kinds(rules: &mut Rules, signals: &[Signal]) -> Vec<Option<NoticeKind>> {
        signals
            .iter()
            .map(|signal| decide(rules, signal).map(|draft| draft.kind))
            .collect()
    }

    #[test]
    fn a_new_open_approval_gives_one_notice_and_a_repeat_gives_none() {
        let mut rules = Rules::new();
        let draft = decide(&mut rules, &approval("a1", true)).unwrap();
        assert_eq!(
            draft,
            NoticeDraft {
                room: room(),
                kind: NoticeKind::Approval,
                member: Some(member("m1")),
                guardrail: None,
                approval: Some(ApprovalId::from("a1")),
            }
        );
        // The same open request again, then its answer: no notice.
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    approval("a1", true),
                    approval("a1", false),
                    approval("a2", false)
                ]
            ),
            [None, None, None]
        );
        // A closed row of the last run (the startup closes them) gives none.
        assert!(rules.open.is_empty());
    }

    #[test]
    fn an_agent_error_needs_a_known_other_state_before_it() {
        let mut rules = Rules::new();
        // The first sight of a member is its baseline.
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    state("m1", MemberState::Error),
                    state("m1", MemberState::Error),
                    state("m1", MemberState::Starting),
                    state("m1", MemberState::Error),
                    state("m1", MemberState::Error),
                ]
            ),
            [None, None, None, Some(NoticeKind::AgentError), None]
        );
        // A member that was idle at the last run and fails after the
        // restart (the recovery and the actor give `starting` first).
        let mut rules = Rules::new();
        rules.seed_status(member("m2"), room(), MemberState::Idle, None);
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    state("m2", MemberState::Starting),
                    state("m2", MemberState::Error)
                ]
            ),
            [None, Some(NoticeKind::AgentError)]
        );
    }

    #[test]
    fn a_member_in_error_before_a_restart_that_fails_again_gives_no_notice() {
        let mut rules = Rules::new();
        rules.seed_status(member("m1"), room(), MemberState::Error, None);
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    state("m1", MemberState::Starting),
                    state("m1", MemberState::Starting),
                    state("m1", MemberState::Error),
                    // After it settled, a new failure gives a notice.
                    state("m1", MemberState::Starting),
                    state("m1", MemberState::Error),
                ]
            ),
            [None, None, None, None, Some(NoticeKind::AgentError)]
        );
    }

    #[test]
    fn a_room_gets_quiet_only_from_a_known_false_after_a_running_member() {
        let mut rules = Rules::new();
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    quiet(true),
                    state("m1", MemberState::Running),
                    quiet(true),
                    quiet(false),
                    // Not quiet, then quiet again with no work (a restart:
                    // the agents only start): no notice.
                    quiet(true),
                    quiet(false),
                    state("m1", MemberState::Starting),
                    state("m1", MemberState::Idle),
                    quiet(true),
                    quiet(false),
                    state("m1", MemberState::Running),
                    state("m1", MemberState::Idle),
                    quiet(true),
                ]
            ),
            [
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(NoticeKind::Quiet)
            ]
        );
    }

    fn merged_of(rules: &mut Rules, signals: &[Signal]) -> Merged {
        let mut pending = Pending::new(WINDOW);
        let now = Instant::now();
        for signal in signals {
            if let Some(draft) = decide(rules, signal) {
                pending.add(draft, now);
            }
        }
        let mut due = pending.take_due(now + WINDOW);
        assert_eq!(due.len(), 1);
        due.remove(0)
    }

    #[test]
    fn a_fact_that_ended_in_the_window_gives_no_notice_and_the_count_shows_what_is_left() {
        // Approvals: a1 and a2 open, a1 answered in the window.
        let mut rules = Rules::new();
        let other = Signal::Approval {
            id: ApprovalId::from("a2"),
            room: room(),
            member: member("m2"),
            open: true,
        };
        let mut merged = merged_of(&mut rules, &[approval("a1", true), other]);
        assert_eq!(merged.count, 2);
        decide(&mut rules, &approval("a1", false));
        assert!(rules.still_true(&mut merged));
        assert_eq!(merged.count, 1);
        assert_eq!(merged.members, [member("m2")]);
        assert_eq!(named_member(&merged), Some(&member("m2")));
        decide(&mut rules, &approval("a2", false));
        assert!(!rules.still_true(&mut merged));

        // An error that is gone.
        let mut rules = Rules::new();
        let mut merged = merged_of(
            &mut rules,
            &[
                state("m1", MemberState::Idle),
                state("m1", MemberState::Error),
            ],
        );
        assert!(rules.still_true(&mut merged.clone()));
        decide(&mut rules, &state("m1", MemberState::Starting));
        assert!(!rules.still_true(&mut merged));

        // A room that is busy again.
        let mut rules = Rules::new();
        let mut merged = merged_of(
            &mut rules,
            &[quiet(false), state("m1", MemberState::Running), quiet(true)],
        );
        assert!(rules.still_true(&mut merged.clone()));
        decide(&mut rules, &quiet(false));
        assert!(!rules.still_true(&mut merged));

        // The API key: a member back on the subscription.
        let mut rules = Rules::new();
        let mut merged = merged_of(&mut rules, &[route(1, "m1", Route::ApiKey)]);
        decide(&mut rules, &route(2, "m1", Route::Subscription));
        assert!(!rules.still_true(&mut merged));

        // A guardrail is an event: it stays.
        let mut rules = Rules::new();
        let mut merged = merged_of(&mut rules, &[guardrail(1, Guardrail::DepthCap)]);
        assert!(rules.still_true(&mut merged));
    }

    #[test]
    fn each_guardrail_gives_a_notice_once_for_each_event_row() {
        let mut rules = Rules::new();
        let drafts: Vec<Option<Guardrail>> = [
            guardrail(5, Guardrail::DepthCap),
            guardrail(5, Guardrail::DepthCap),
            guardrail(4, Guardrail::TurnLimit),
            guardrail(6, Guardrail::TurnLimit),
            guardrail(7, Guardrail::TurnBudget),
        ]
        .iter()
        .map(|signal| decide(&mut rules, signal).and_then(|draft| draft.guardrail))
        .collect();
        assert_eq!(
            drafts,
            [
                Some(Guardrail::DepthCap),
                None,
                None,
                Some(Guardrail::TurnLimit),
                Some(Guardrail::TurnBudget)
            ]
        );
    }

    #[test]
    fn route_changed_to_the_key_gives_one_notice_until_the_member_moves_back() {
        let mut rules = Rules::new();
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    route(1, "m1", Route::ApiKey),
                    // Issue #347: a close and reopen repeats the event.
                    route(2, "m1", Route::ApiKey),
                    route(3, "m1", Route::Subscription),
                    route(4, "m1", Route::ApiKey),
                    route(5, "m2", Route::Subscription),
                ]
            ),
            [
                Some(NoticeKind::ApiKeyRoute),
                None,
                None,
                Some(NoticeKind::ApiKeyRoute),
                None
            ]
        );
    }

    #[test]
    fn the_seed_keeps_the_state_of_the_last_run_from_a_second_notice() {
        let mut rules = Rules::new();
        rules.seed_status(
            member("m1"),
            room(),
            MemberState::Error,
            Some(Route::ApiKey),
        );
        rules.seed_quiet(room(), true);
        assert_eq!(
            kinds(
                &mut rules,
                &[
                    route(1, "m1", Route::ApiKey),
                    state("m1", MemberState::Starting),
                    quiet(false),
                    state("m1", MemberState::Error),
                    quiet(true),
                ]
            ),
            [None, None, None, None, None]
        );
    }

    #[test]
    fn a_deleted_room_forgets_its_state() {
        let mut rules = Rules::new();
        decide(&mut rules, &approval("a1", true));
        decide(&mut rules, &state("m1", MemberState::Idle));
        decide(&mut rules, &route(3, "m1", Route::ApiKey));
        decide(&mut rules, &quiet(false));
        assert_eq!(
            decide(&mut rules, &Signal::RoomDeleted { room: room() }),
            None
        );
        assert!(rules.open.is_empty());
        assert!(rules.members.is_empty());
        assert!(rules.api_key.is_empty());
        assert!(rules.quiet.is_empty());
        assert!(rules.last_event.is_empty());
    }

    #[test]
    fn each_toggle_turns_off_only_its_kind() {
        let all = [
            NoticeKind::Approval,
            NoticeKind::AgentError,
            NoticeKind::Guardrail,
            NoticeKind::Quiet,
            NoticeKind::ApiKeyRoute,
        ];
        let defaults = NotificationSettings::default();
        let on: Vec<bool> = all.iter().map(|kind| kind.enabled(&defaults)).collect();
        // Decision 6 and section 6.3: quiet is off by default.
        assert_eq!(on, [true, true, true, false, true]);
        let everything = NotificationSettings {
            approval: true,
            agent_error: true,
            guardrail: true,
            quiet: true,
            api_key_route: true,
        };
        for (index, kind) in all.iter().enumerate() {
            let mut settings = everything;
            match kind {
                NoticeKind::Approval => settings.approval = false,
                NoticeKind::AgentError => settings.agent_error = false,
                NoticeKind::Guardrail => settings.guardrail = false,
                NoticeKind::Quiet => settings.quiet = false,
                NoticeKind::ApiKeyRoute => settings.api_key_route = false,
            }
            for (other, other_kind) in all.iter().enumerate() {
                assert_eq!(other_kind.enabled(&settings), other != index, "{kind:?}");
            }
        }
    }

    fn draft(kind: NoticeKind, room: &str, member: Option<&str>) -> NoticeDraft {
        NoticeDraft {
            room: RoomId::from(room),
            kind,
            member: member.map(MemberId::from),
            guardrail: (kind == NoticeKind::Guardrail).then_some(Guardrail::DepthCap),
            approval: None,
        }
    }

    #[test]
    fn the_drafts_of_one_room_and_kind_merge_for_ten_seconds() {
        let mut pending = Pending::new(WINDOW);
        let start = Instant::now();
        pending.add(draft(NoticeKind::Approval, "r1", Some("a")), start);
        pending.add(
            draft(NoticeKind::Approval, "r1", Some("b")),
            start + Duration::from_secs(3),
        );
        pending.add(
            draft(NoticeKind::Approval, "r1", Some("a")),
            start + Duration::from_secs(9),
        );
        // Another room and another kind have their own windows.
        pending.add(
            draft(NoticeKind::Approval, "r2", Some("c")),
            start + Duration::from_secs(1),
        );
        pending.add(
            draft(NoticeKind::AgentError, "r1", Some("a")),
            start + Duration::from_secs(2),
        );
        assert_eq!(pending.len(), 3);
        assert_eq!(pending.next_due(), Some(start + WINDOW));
        assert!(
            pending
                .take_due(start + WINDOW - Duration::from_millis(1))
                .is_empty()
        );
        let due = pending.take_due(start + WINDOW);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].count, 3);
        assert_eq!(due[0].members, [member("a"), member("b")]);
        assert_eq!(
            text(&due[0], "billing", None),
            "\"billing\": 3 approvals wait"
        );
        // A draft after the end opens a new window of ten seconds.
        let late = start + WINDOW + Duration::from_secs(1);
        pending.add(draft(NoticeKind::Approval, "r1", Some("a")), late);
        let due = pending.take_due(late + WINDOW);
        let rooms: Vec<(&str, NoticeKind, u32)> = due
            .iter()
            .map(|merged| (merged.room.as_str(), merged.kind, merged.count))
            .collect();
        assert_eq!(
            rooms,
            [
                ("r2", NoticeKind::Approval, 1),
                ("r1", NoticeKind::AgentError, 1),
                ("r1", NoticeKind::Approval, 1)
            ]
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn a_deferred_window_merges_with_a_new_one_and_a_deleted_room_drops_both() {
        let mut pending = Pending::new(WINDOW);
        let start = Instant::now();
        pending.add(draft(NoticeKind::Guardrail, "r1", None), start);
        let due = pending.take_due(start + WINDOW).remove(0);
        pending.add(draft(NoticeKind::Guardrail, "r1", None), start + WINDOW);
        pending.defer(due, start + WINDOW + Duration::from_secs(1));
        assert_eq!(pending.len(), 1);
        let merged = pending.take_due(start + WINDOW * 3).remove(0);
        assert_eq!(merged.count, 2);
        assert_eq!(
            text(&merged, "r", None),
            "\"r\": guardrails held 2 messages (depth cap)"
        );
        pending.add(draft(NoticeKind::Quiet, "r1", None), start);
        pending.add(draft(NoticeKind::Quiet, "r2", None), start);
        pending.drop_room(&RoomId::from("r1"));
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn each_text_of_the_table_names_only_the_room_the_agent_and_the_kind() {
        let merged = |kind, count, members: &[&str], guardrails: &[Guardrail]| Merged {
            room: room(),
            kind,
            count,
            members: members.iter().map(|id| member(id)).collect(),
            guardrails: guardrails.iter().copied().collect(),
            approvals: Vec::new(),
            due: Instant::now(),
        };
        let one = |kind| merged(kind, 1, &["m1"], &[]);
        let cases = [
            (
                one(NoticeKind::Approval),
                "\"billing\": \"impl\" needs approval",
            ),
            (
                one(NoticeKind::AgentError),
                "\"billing\": \"impl\" stopped with an error",
            ),
            (
                merged(NoticeKind::Guardrail, 1, &[], &[Guardrail::TurnBudget]),
                "\"billing\": a guardrail held a message (turn budget)",
            ),
            (
                merged(NoticeKind::Quiet, 1, &[], &[]),
                "\"billing\" is quiet",
            ),
            (
                one(NoticeKind::ApiKeyRoute),
                "\"billing\": \"impl\" now uses your API key",
            ),
            (
                merged(NoticeKind::AgentError, 3, &["m1", "m2"], &[]),
                "\"billing\": 2 agents stopped with an error",
            ),
            (
                merged(NoticeKind::ApiKeyRoute, 2, &["m1", "m2"], &[]),
                "\"billing\": 2 agents now use your API key",
            ),
            (
                merged(
                    NoticeKind::Guardrail,
                    2,
                    &["m1"],
                    &[Guardrail::DepthCap, Guardrail::TurnLimit],
                ),
                "\"billing\": guardrails held 2 messages (depth cap, turn limit)",
            ),
        ];
        for (merged, want) in cases {
            let agent = named_member(&merged).map(|_| "impl");
            assert_eq!(text(&merged, "billing", agent), want);
        }
        // A name loses its hidden characters, and a quote becomes '.
        let tricky = "bi\u{202e}ll\u{200b}ing\u{2028}\"x\"\u{e0041}";
        assert_eq!(
            text(&merged(NoticeKind::Quiet, 1, &[], &[]), tricky, None),
            "\"billing 'x'\" is quiet"
        );
        // A name loses its control characters and gets a limit.
        let long = format!("a\nb{}", "x".repeat(100));
        let shown = text(&merged(NoticeKind::Quiet, 1, &[], &[]), &long, None);
        assert!(!shown.contains('\n'));
        assert_eq!(
            shown.chars().count(),
            MAX_NAME_CHARS + "\"\" is quiet".len()
        );
    }

    #[test]
    fn only_the_events_of_the_table_give_a_signal_and_a_signal_holds_no_text() {
        let marker = "MARKER-BODY-7";
        let activity = UiEvent::Activity(ActivityEvent {
            room_id: room(),
            member_id: member("m1"),
            turn_id: None,
            kind: ActivityKind::Text,
            text: Some(marker.into()),
            tool: None,
            ok: None,
            stop: None,
        });
        assert_eq!(Signal::from_event(&activity), None);
        let approval = UiEvent::ApprovalChanged(ApprovalView {
            id: ApprovalId::from("a1"),
            room_id: room(),
            member_id: member("m1"),
            member_name: Some("impl".into()),
            room_name: Some("billing".into()),
            tool: "Bash".into(),
            input: marker.into(),
            cwd: Some(format!("/{marker}")),
            note: Some(marker.into()),
            state: ApprovalState::Open,
            reason: None,
            remember: false,
            created_at: 0,
            answered_at: None,
        });
        let signal = Signal::from_event(&approval).unwrap();
        assert!(!format!("{signal:?}").contains(marker));
        assert_eq!(signal, approval_signal());
        let event = |kind| {
            UiEvent::RoomEvent(RoomEventView {
                id: 9,
                room_id: room(),
                at_seq: 1,
                kind,
                created_at: 0,
            })
        };
        assert_eq!(Signal::from_event(&event(RoomEventKind::Resumed)), None);
        assert_eq!(
            Signal::from_event(&event(RoomEventKind::Paused {
                reason: PauseReason::Human
            })),
            None
        );
        assert_eq!(
            Signal::from_event(&event(RoomEventKind::Paused {
                reason: PauseReason::TurnBudget
            })),
            Some(guardrail(9, Guardrail::TurnBudget))
        );
        assert_eq!(
            Signal::from_event(&event(RoomEventKind::RouteChanged {
                member: member("m1"),
                route: Route::ApiKey
            })),
            Some(route(9, "m1", Route::ApiKey))
        );
        assert_eq!(
            Signal::from_event(&UiEvent::RoomDeleted(RoomDeleted { room_id: room() })),
            Some(Signal::RoomDeleted { room: room() })
        );
    }

    fn approval_signal() -> Signal {
        approval("a1", true)
    }
}
