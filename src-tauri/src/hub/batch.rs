//! The turn input of a claim: a [`TurnBatch`] from the claimed rows
//! (`docs/design.md`, section 4.1; `docs/design-m2.md`, sections 5.2 and
//! 7.1).
//!
//! The batch carries each change of the roster and the brief since the last
//! turn of the agent (#210), and each change of the role or the prompt of
//! the agent itself (the `[you]` block, `docs/design-m3.md`, section 11.4):
//! the protocol card of a live session does not change, so the turn input
//! brings the change. The hub keeps the revisions of the parts that each
//! input carries (`input_revs`, section 8.5). When the agent got the input
//! (`Done` or a counted `Retry`), [`Hub::finish_revs`] writes them to
//! `members.seen`. A retry with no attempt, a crash and a restart keep the
//! old `seen`, so the change comes again: a repeat, never a loss. At startup
//! and at a reopen, an agent that starts a new session gets the revisions of
//! now as its `seen` ([`Hub::seen_at_start`]).

use super::actor::Hub;
use super::{
    Addressee, Cut, ItemRouting, PartialRevs, RosterEntry, SelfUpdate, TurnBatch, TurnItem,
};
use crate::model::{
    ContextRevs, Delivery, GATE_PREVIEW_BYTES, InputId, Member, MemberId, MemberKind, Message,
    Room, RoomState,
};
use crate::store::InputOutcome;

impl Hub {
    /// Builds the turn input of the claimed deliveries of `member`, in `seq`
    /// order. `member` and `room` are the rows before the claim, and
    /// `roster` is the roster of the room, read before the claim. `input`
    /// is the ID of the claim: the hub keeps the context revisions of the
    /// batch under it (`input_revs`). It reads nothing and cannot fail, so
    /// no step that can fail comes between the commit of the claim and its
    /// answer.
    pub(super) fn build(
        &mut self,
        member: &Member,
        room: &Room,
        roster: &[Member],
        input: &InputId,
        claimed: &[(Delivery, Message)],
    ) -> TurnBatch {
        let items: Vec<TurnItem> = claimed
            .iter()
            .map(|(delivery, message)| {
                // The roster holds each sender: a message names a member of
                // its room, and a member row is never deleted.
                let sender = roster.iter().find(|row| row.id == message.from);
                if sender.is_none() {
                    tracing::warn!(
                        room = %message.room_id,
                        seq = message.seq,
                        from = %message.from,
                        "the sender of a claimed message is not in the roster; \
                         the turn input names its member ID"
                    );
                }
                let (body, routing) = item_routing(member, delivery, message, roster);
                TurnItem {
                    seq: message.seq,
                    from_name: sender
                        .map_or_else(|| message.from.to_string(), |row| row.name.clone()),
                    from_kind: sender.map_or(MemberKind::Agent, |row| row.kind),
                    kind: message.kind,
                    reply_to: message.reply_to,
                    body,
                    routing,
                }
            })
            .collect();
        let needs_routing = items
            .iter()
            .filter(|item| matches!(item.routing, ItemRouting::Waits { .. }))
            .count();

        // The context of the room and of the agent now, and what the agent
        // has (`docs/design-m2.md`, section 7.1; `docs/design-m3.md`,
        // section 11.4).
        let roster_changed = room.roster_rev > member.seen.roster;
        let brief_changed = room.brief_rev > member.seen.brief;
        let you_changed = member.prompt_rev > member.seen.prompt;
        // Only the parts that the batch carries (`docs/design-m3.md`,
        // section 8.5): a compaction inside the turn can reset `seen` of a
        // part that the turn did not carry, and the finish must not raise
        // it again.
        let revs = PartialRevs {
            roster: roster_changed.then_some(room.roster_rev),
            brief: brief_changed.then_some(room.brief_rev),
            prompt: you_changed.then_some(member.prompt_rev),
        };
        if revs != PartialRevs::default() {
            self.input_revs.insert(input.clone(), revs);
        }

        TurnBatch {
            room_name: room.name.clone(),
            recipient_name: member.name.clone(),
            items,
            roster: roster_changed.then(|| roster_entries(member, roster)),
            brief: brief_changed.then(|| room.brief.clone()),
            needs_routing: u32::try_from(needs_routing).unwrap_or(u32::MAX),
            you: you_changed.then(|| SelfUpdate {
                role: member.role.clone(),
                prompt: member.prompt.clone(),
            }),
        }
    }

    /// At the end of a turn: when the agent got the input (`Done` or a
    /// counted `Retry`), writes `members.seen` from the revisions of its
    /// inputs, and forgets them (`docs/design-m2.md`, section 7.1). A retry
    /// with no attempt forgets them and writes nothing. A failure is
    /// logged: the update then comes one more time.
    pub(super) async fn finish_revs(
        &mut self,
        member: &MemberId,
        inputs: &[InputId],
        outcome: InputOutcome,
    ) {
        let carried = inputs
            .iter()
            .filter_map(|input| self.input_revs.remove(input))
            .reduce(max_partial);
        let got = match outcome {
            InputOutcome::Done => true,
            InputOutcome::Retry { count_attempt } => count_attempt,
        };
        let Some(carried) = carried.filter(|_| got) else {
            return;
        };
        // `seen` never moves back: an input carries the revisions of its
        // claim, and a later change can be in `seen` already.
        let seen = match self.store.member(member).await {
            Ok(Some(row)) => row.seen,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(member = %member, %error, "cannot read the context revisions of a member; the update comes again");
                return;
            }
        };
        let next = raise(seen, carried);
        if next == seen {
            return;
        }
        if let Err(error) = self.writer.set_seen(member, &next).await {
            tracing::warn!(member = %member, %error, "cannot write the context revisions of a member; the update comes again");
        }
    }

    /// At startup, before the first command: [`Self::seen_at_start`] for
    /// each room that is not `closed`, because the supervisor starts the
    /// agents of those rooms (`docs/design-m2.md`, sections 6.3 and 7.1). A
    /// failed read is logged: the update then comes one more time.
    pub(super) async fn seen_at_startup(&mut self) {
        let rooms = match self.store.rooms().await {
            Ok(rooms) => rooms,
            Err(error) => {
                tracing::warn!(%error, "cannot read the rooms for the context revisions; the update comes again");
                return;
            }
        };
        for room in rooms.iter().filter(|room| room.state != RoomState::Closed) {
            match self.store.members(&room.id).await {
                Ok(members) => self.seen_at_start(room, &members).await,
                Err(error) => {
                    tracing::warn!(room = %room.id, %error, "cannot read the members for the context revisions; the update comes again");
                }
            }
        }
    }

    /// The hub learns that the agents of the room start: at startup and at
    /// a reopen. An active agent with no open session row starts a new
    /// session, whose protocol card holds the revisions of the room now, so
    /// its `seen` becomes those revisions (`docs/design-m2.md`, section
    /// 7.1). An agent with an open session row resumes, and keeps its
    /// `seen`. The card is read after this step, and the revisions never
    /// move back, so `seen` is never ahead of the card. A failure is logged:
    /// the update then comes one more time, which is no loss.
    pub(super) async fn seen_at_start(&mut self, room: &Room, members: &[Member]) {
        // The card of a new session also holds the role and the prompt of
        // now (`docs/design-m3.md`, section 11.4).
        let now = |member: &Member| ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: member.prompt_rev,
        };
        let sessions = self.store.supervisor();
        for member in members.iter().filter(|member| {
            member.kind == MemberKind::Agent
                && member.removed_at.is_none()
                && member.seen != now(member)
        }) {
            match sessions.open_session_of(&member.id).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    let next = max_revs(member.seen, now(member));
                    if let Err(error) = self.writer.set_seen(&member.id, &next).await {
                        tracing::warn!(member = %member.id, %error, "cannot write the context revisions of a new session; the update comes again");
                    }
                }
                Err(error) => {
                    tracing::warn!(member = %member.id, %error, "cannot read the session of a member; the update comes again");
                }
            }
        }
    }
}

/// The higher revision of each part.
fn max_revs(a: ContextRevs, b: ContextRevs) -> ContextRevs {
    ContextRevs {
        roster: a.roster.max(b.roster),
        brief: a.brief.max(b.brief),
        prompt: a.prompt.max(b.prompt),
    }
}

/// The higher revision of each part that one of the two inputs carried.
fn max_partial(a: PartialRevs, b: PartialRevs) -> PartialRevs {
    let max = |a: Option<u32>, b: Option<u32>| match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    PartialRevs {
        roster: max(a.roster, b.roster),
        brief: max(a.brief, b.brief),
        prompt: max(a.prompt, b.prompt),
    }
}

/// `seen` with each part that the inputs carried raised to its revision.
/// `seen` never moves back.
fn raise(seen: ContextRevs, carried: PartialRevs) -> ContextRevs {
    ContextRevs {
        roster: seen.roster.max(carried.roster.unwrap_or(0)),
        brief: seen.brief.max(carried.brief.unwrap_or(0)),
        prompt: seen.prompt.max(carried.prompt.unwrap_or(0)),
    }
}

/// The body and the routing label of one claimed delivery
/// (`docs/design-m2.md`, section 7.2; `docs/design-m5.md`, section 11.3). A
/// delivery that a decision made names who routed it. A redirect turns a
/// `needs_routing` row into a routed row, so a row is never both.
///
/// A gate delivery (`needs_routing`) gives `ItemRouting::Waits`: the named
/// members of the message (`to`), its depth, and the cut. Only a gate item
/// is cut: a body with more than `GATE_PREVIEW_BYTES` bytes keeps its first
/// part, up to the last character boundary at or before that size.
fn item_routing(
    reader: &Member,
    delivery: &Delivery,
    message: &Message,
    roster: &[Member],
) -> (String, ItemRouting) {
    if delivery.needs_routing {
        let (body, cut) = gate_preview(&message.body);
        let to = message
            .to
            .iter()
            .map(|id| addressee(reader, id, roster))
            .collect();
        let routing = ItemRouting::Waits {
            again: delivery.reflagged,
            to,
            depth: message.depth,
            cut,
        };
        return (body.to_owned(), routing);
    }
    let routing = match &delivery.routed_by {
        Some(router) => ItemRouting::RoutedBy {
            name: roster
                .iter()
                .find(|row| &row.id == router)
                .map_or_else(|| router.to_string(), |row| row.name.clone()),
            note: delivery.route_note.clone(),
        },
        None => ItemRouting::Plain,
    };
    (message.body.clone(), routing)
}

/// One named member of a gate item. The roster holds each member of the
/// room, also a removed one: a member row is never deleted. A missing row
/// gives its member ID as the name.
fn addressee(reader: &Member, id: &MemberId, roster: &[Member]) -> Addressee {
    let row = roster.iter().find(|row| &row.id == id);
    Addressee {
        name: row.map_or_else(|| id.to_string(), |row| row.name.clone()),
        kind: row.map_or(MemberKind::Agent, |row| row.kind),
        you: id == &reader.id,
        removed: row.is_some_and(|row| row.removed_at.is_some()),
    }
}

/// The shown part of the body of a gate item, and the cut when the body has
/// more than `GATE_PREVIEW_BYTES` bytes (`docs/design-m5.md`, section 11.3).
fn gate_preview(body: &str) -> (&str, Option<Cut>) {
    if body.len() <= GATE_PREVIEW_BYTES {
        return (body, None);
    }
    let shown = body.floor_char_boundary(GATE_PREVIEW_BYTES);
    let cut = Cut {
        shown,
        total: body.len(),
    };
    (&body[..shown], Some(cut))
}

/// The roster line: each active member, in roster order. Each other active
/// agent whose roster entry changed after the last roster that the reader
/// got (`roster_at > seen.roster`) has its description (`docs/design-m5.md`,
/// section 12.3; issue #428): its join, a new role, a new description, a
/// new prompt, or a replace of the moderator. Such an entry has its prompt
/// too, but only when the reader is the moderator: an ordinary agent gets
/// no prompt of another member (it can call `members(prompts: true)`). The
/// reader gets a change of its own prompt in the `[you]` block, and the
/// human has no description and no prompt.
fn roster_entries(reader: &Member, roster: &[Member]) -> Vec<RosterEntry> {
    roster
        .iter()
        .filter(|row| row.removed_at.is_none())
        .map(|row| {
            let changed = row.id != reader.id
                && row.kind == MemberKind::Agent
                && row.roster_at > reader.seen.roster;
            RosterEntry {
                name: row.name.clone(),
                role: row.role.clone(),
                kind: row.kind,
                is_moderator: row.is_moderator,
                about: changed.then(|| row.about.clone()),
                prompt: (changed && reader.is_moderator).then(|| row.prompt.clone()),
            }
        })
        .collect()
}

/// The roster and brief updates and the routing labels through the real hub
/// and the real store (`docs/design-m2.md`, sections 5.4 and 7.1). The test
/// plays the supervisor: it claims and finishes as a member actor does.
#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use tokio::task::JoinHandle;

    use crate::events::{EventSink, RecordingSink};
    use crate::hub::{
        Claim, HubHandle, ItemRouting, PostOrigin, RosterEntry, SupervisorLink, TurnBatch,
        spawn_hub,
    };
    use crate::model::GATE_PREVIEW_BYTES;
    use crate::model::{
        CatchUp, CatchUpKind, ContextRevs, DecisionDraft, InputId, MemberId, MemberKind,
        MessageDraft, NewAgent, NewMember, NewRoom, ProviderId, RoomAction, RoomId, RoomPatch,
        RoomSettings, Route, SessionId, SessionOrigin, TurnId,
    };
    use crate::store::{DATABASE_FILE, InputOutcome, Store};

    /// The wakes of the hub, in order.
    #[derive(Default)]
    struct Link {
        wakes: Mutex<Vec<MemberId>>,
    }

    impl Link {
        fn take(&self) -> Vec<MemberId> {
            std::mem::take(&mut *self.wakes.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl SupervisorLink for Link {
        fn member_added(&self, _member: MemberId) {}
        fn wake(&self, member: MemberId) {
            self.wakes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(member);
        }
        fn stop_member(&self, _member: MemberId, _end_session: bool) {}
    }

    struct Harness {
        dir: tempfile::TempDir,
        store: Store,
        link: Arc<Link>,
        hub: HubHandle,
        task: JoinHandle<()>,
        room: RoomId,
    }

    fn agent(name: &str, is_moderator: bool) -> NewAgent {
        NewAgent {
            about: String::new(),
            name: name.to_owned(),
            role: format!("the role of {name}"),
            provider: ProviderId::from("test-provider"),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator,
            worktree: false,
            permission_preset: crate::model::PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        }
    }

    fn start(store: &Store, link: &Arc<Link>) -> (HubHandle, JoinHandle<()>) {
        let writer = store.take_hub_writer().unwrap();
        spawn_hub(
            writer,
            store.clone(),
            Arc::clone(link) as Arc<dyn SupervisorLink>,
            Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
        )
    }

    impl Harness {
        /// A room with these agents. `lead` is the moderator. M5
        /// (`docs/design-m5.md`, section 13.1): each room has a moderator,
        /// so a room with no `lead` in `agents` gets one too.
        async fn new(agents: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
            let link = Arc::new(Link::default());
            let (hub, task) = start(&store, &link);
            let spec = NewRoom {
                full_auto: false,
                name: "billing".to_owned(),
                brief: "the first brief".to_owned(),
                repo_path: dir.path().to_str().unwrap().to_owned(),
                base_branch: None,
                settings: RoomSettings::default(),
                agents: agents
                    .iter()
                    .filter(|name| **name != "lead")
                    .map(|name| agent(name, false))
                    .collect(),
                moderator: Some(crate::model::NewModerator {
                    name: "lead".to_owned(),
                    settings: crate::model::ModeratorSettings {
                        about: String::new(),
                        provider: ProviderId::from("test-provider"),
                        model: None,
                        effort: None,
                        prompt: String::new(),
                        context_policy: None,
                        compact_threshold: None,
                    },
                }),
            };
            let room = hub.create_room(spec).await.unwrap().room.id;
            link.take();
            Self {
                dir,
                store,
                link,
                hub,
                task,
                room,
            }
        }

        /// A crash and a start of the core: a new store on the same file,
        /// `recover`, and a new hub with no memory of the old one.
        async fn restart(&mut self) {
            self.hub.shutdown().await;
            (&mut self.task).await.unwrap();
            self.store.close().await;
            self.store = Store::open(&self.dir.path().join(DATABASE_FILE))
                .await
                .unwrap();
            let mut writer = self.store.take_hub_writer().unwrap();
            writer.recover().await.unwrap();
            let (hub, task) = spawn_hub(
                writer,
                self.store.clone(),
                Arc::clone(&self.link) as Arc<dyn SupervisorLink>,
                Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
            );
            self.hub = hub;
            self.task = task;
        }

        async fn id(&self, name: &str) -> MemberId {
            self.store
                .members(&self.room)
                .await
                .unwrap()
                .into_iter()
                .find(|member| member.name == name)
                .unwrap()
                .id
        }

        async fn seen(&self, name: &str) -> ContextRevs {
            let id = self.id(name).await;
            self.store.member(&id).await.unwrap().unwrap().seen
        }

        async fn post(&self, to: &[&str], body: &str) {
            let draft = MessageDraft {
                to: to.iter().map(|name| (*name).to_owned()).collect(),
                body: body.to_owned(),
                kind: None,
                reply_to: None,
                urgent: false,
            };
            self.hub
                .post(
                    PostOrigin::Human {
                        room: self.room.clone(),
                    },
                    draft,
                )
                .await
                .unwrap();
        }

        async fn post_as(&self, from: &str, body: &str) {
            let draft = MessageDraft {
                to: Vec::new(),
                body: body.to_owned(),
                kind: None,
                reply_to: None,
                urgent: false,
            };
            let id = self.id(from).await;
            self.hub.post(PostOrigin::Member(id), draft).await.unwrap();
        }

        async fn claim(&self, name: &str, input: &str) -> TurnBatch {
            let id = self.id(name).await;
            match self
                .hub
                .claim_deliveries(id, InputId::from(input))
                .await
                .unwrap()
            {
                Claim::Batch(batch) => batch,
                other => panic!("{name} has a batch: {other:?}"),
            }
        }

        async fn finish(&self, name: &str, input: &str, outcome: InputOutcome) {
            let id = self.id(name).await;
            self.hub
                .finish_inputs(
                    id,
                    vec![InputId::from(input)],
                    Some(TurnId::from(format!("turn-{input}"))),
                    outcome,
                )
                .await
                .unwrap();
        }

        /// A post to `name`, a claim and a finish: one delivery turn.
        async fn turn(&self, name: &str, input: &str, outcome: InputOutcome) -> TurnBatch {
            self.post(&[name], &format!("message for {input}")).await;
            let batch = self.claim(name, input).await;
            self.finish(name, input, outcome).await;
            batch
        }

        /// An open session row of the agent: its actor resumes at a start.
        async fn open_session(&self, name: &str) {
            let id = self.id(name).await;
            self.store
                .supervisor()
                .open_session(
                    &id,
                    &SessionId::from(format!("vendor-{name}")),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
        }

        async fn add(&self, name: &str) {
            let member = NewMember {
                agent: agent(name, false),
                catch_up: CatchUp {
                    kind: CatchUpKind::None,
                    count: 0,
                },
                adopt: None,
            };
            self.hub
                .add_member(self.room.clone(), member)
                .await
                .unwrap();
            self.link.take();
        }

        async fn set_brief(&self, brief: &str) {
            let patch = RoomPatch {
                brief: Some(brief.to_owned()),
                settings: None,
            };
            self.hub
                .update_room(self.room.clone(), patch)
                .await
                .unwrap();
        }
    }

    fn names(roster: &[RosterEntry]) -> Vec<&str> {
        roster.iter().map(|entry| entry.name.as_str()).collect()
    }

    const DONE: InputOutcome = InputOutcome::Done;
    const NO_ATTEMPT: InputOutcome = InputOutcome::Retry {
        count_attempt: false,
    };
    const COUNTED: InputOutcome = InputOutcome::Retry {
        count_attempt: true,
    };

    #[tokio::test]
    async fn an_agent_gets_the_roster_line_one_time_after_a_join() {
        let h = Harness::new(&["impl", "reviewer"]).await;
        // No change since the start: no roster line, no brief.
        let batch = h.turn("impl", "a", DONE).await;
        assert_eq!((batch.roster, batch.brief), (None, None));

        h.add("late").await;
        let batch = h.turn("impl", "b", DONE).await;
        let roster = batch.roster.unwrap();
        // The roster order of the store: the join order. M5: the moderator
        // row of the create comes after the agents of the spec.
        assert_eq!(
            names(&roster),
            ["impl", "reviewer", "lead", "human", "late"]
        );
        let moderators: Vec<bool> = roster.iter().map(|entry| entry.is_moderator).collect();
        assert_eq!(moderators, [false, false, true, false, false]);
        assert_eq!(roster[3].kind, MemberKind::Human);
        assert_eq!(batch.brief, None);
        // One time only.
        assert_eq!(h.turn("impl", "c", DONE).await.roster, None);
        // A member that starts after the change does not get it: its card
        // holds the roster.
        assert_eq!(h.turn("late", "d", DONE).await.roster, None);
        // The other agent gets it at its next turn.
        assert!(h.turn("reviewer", "e", DONE).await.roster.is_some());
    }

    #[tokio::test]
    async fn a_failed_turn_with_no_attempt_brings_the_update_again() {
        let h = Harness::new(&["impl"]).await;
        h.add("late").await;
        h.set_brief("the second brief").await;
        let first = h.turn("impl", "a", NO_ATTEMPT).await;
        assert!(first.roster.is_some());
        assert_eq!(first.brief.as_deref(), Some("the second brief"));
        assert_eq!(h.seen("impl").await, ContextRevs::default());
        // The claim after the retry has the returned message and the update.
        let again = h.claim("impl", "b").await;
        assert_eq!(again.roster, first.roster);
        assert_eq!(again.brief, first.brief);
        // A counted retry: the agent got the input.
        h.finish("impl", "b", COUNTED).await;
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        let revs = ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: 0,
        };
        assert_eq!(h.seen("impl").await, revs);
        let batch = h.claim("impl", "c").await;
        assert_eq!((batch.roster, batch.brief), (None, None));
    }

    /// Design-m2 7.1: at a restart and at a reopen, an agent with no open
    /// session row starts a new session, whose card holds the revisions of
    /// now. Its `seen` becomes those revisions, so its first delivery turn
    /// has no update. An agent that resumes keeps its `seen`.
    #[tokio::test]
    async fn a_new_session_at_a_restart_or_a_reopen_sets_seen() {
        let mut h = Harness::new(&["impl", "reviewer"]).await;
        h.open_session("reviewer").await;
        h.add("late").await;
        h.set_brief("a new brief").await;
        let resumed = h.seen("reviewer").await;
        h.restart().await;
        // A command waits for the startup steps of the hub.
        h.hub.mark_read(h.room.clone(), 0).await.unwrap();
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        let now = ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: 0,
        };
        assert_eq!(h.seen("impl").await, now);
        assert_eq!(h.seen("reviewer").await, resumed);
        assert_ne!(resumed, now);
        let batch = h.turn("impl", "a", DONE).await;
        assert_eq!((batch.roster, batch.brief), (None, None));
        let batch = h.turn("reviewer", "b", DONE).await;
        assert!(batch.roster.is_some() && batch.brief.is_some());

        // A reopen: the same rule.
        h.set_brief("the brief before the close").await;
        h.hub
            .set_room_state(h.room.clone(), RoomAction::Close)
            .await
            .unwrap();
        h.hub
            .set_room_state(h.room.clone(), RoomAction::Reopen)
            .await
            .unwrap();
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        assert_eq!(h.seen("impl").await.brief, room.brief_rev);
        assert_eq!(h.seen("reviewer").await.brief, now.brief);
        assert!(now.brief < room.brief_rev);
    }

    #[tokio::test]
    async fn a_restart_of_the_hub_brings_the_update_again() {
        let mut h = Harness::new(&["impl"]).await;
        // The agent resumes its session at each restart, so its `seen` stays.
        h.open_session("impl").await;
        h.add("late").await;
        h.post(&["impl"], "first").await;
        assert!(h.claim("impl", "a").await.roster.is_some());
        // The core stops in the turn; the hub forgets the input revisions.
        h.restart().await;
        assert!(h.claim("impl", "b").await.roster.is_some());
        // A finish after a restart of an input that the hub does not know
        // writes nothing: the update comes again.
        h.restart().await;
        let batch = h.claim("impl", "c").await;
        assert!(batch.roster.is_some());
        h.restart().await;
        h.finish("impl", "c", DONE).await;
        assert_eq!(h.seen("impl").await, ContextRevs::default());
        assert!(h.turn("impl", "d", DONE).await.roster.is_some());
        assert_eq!(h.turn("impl", "e", DONE).await.roster, None);
    }

    /// Two inputs that finish out of order: the earlier input carries
    /// older revisions, and `seen` keeps the higher ones.
    #[tokio::test]
    async fn seen_never_moves_back_when_inputs_finish_out_of_order() {
        let h = Harness::new(&["impl"]).await;
        h.add("second").await;
        h.post(&["impl"], "first").await;
        // M5: the roster also has the moderator.
        let older = h.claim("impl", "a").await;
        assert_eq!(names(&older.roster.unwrap()).len(), 4);
        h.add("third").await;
        h.post(&["impl"], "second").await;
        let newer = h.claim("impl", "b").await;
        assert_eq!(names(&newer.roster.unwrap()).len(), 5);
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        let latest = ContextRevs {
            roster: room.roster_rev,
            brief: room.brief_rev,
            prompt: 0,
        };
        h.finish("impl", "b", DONE).await;
        assert_eq!(h.seen("impl").await, latest);
        h.finish("impl", "a", DONE).await;
        assert_eq!(h.seen("impl").await, latest);
        assert_eq!(h.turn("impl", "c", DONE).await.roster, None);
    }

    #[tokio::test]
    async fn a_brief_change_reaches_the_next_delivery_turn_and_starts_no_turn() {
        let h = Harness::new(&["impl", "reviewer"]).await;
        h.set_brief("the new brief").await;
        // No wake and no delivery: the change starts no turn.
        assert!(h.link.take().is_empty());
        let impl_id = h.id("impl").await;
        assert_eq!(
            h.hub
                .claim_deliveries(impl_id, InputId::from("x"))
                .await
                .unwrap(),
            Claim::Nothing
        );
        let batch = h.turn("impl", "a", DONE).await;
        assert_eq!(batch.brief.as_deref(), Some("the new brief"));
        assert_eq!(batch.roster, None);
        assert_eq!(h.turn("impl", "b", DONE).await.brief, None);
        // Two changes before the next turn: the last brief comes one time.
        h.set_brief("brief three").await;
        h.set_brief("brief four").await;
        assert_eq!(
            h.turn("impl", "c", DONE).await.brief.as_deref(),
            Some("brief four")
        );
        assert_eq!(
            h.turn("reviewer", "d", DONE).await.brief.as_deref(),
            Some("brief four")
        );
    }

    #[tokio::test]
    async fn the_moderator_gets_the_routing_labels() {
        let h = Harness::new(&["lead", "impl", "reviewer"]).await;
        // Rule 6: the message of an agent to nobody waits at the gate.
        h.post_as("impl", "who reviews this?").await;
        let first = h.claim("lead", "a").await;
        assert_eq!(first.needs_routing, 1);
        assert_eq!(
            first.items[0].routing,
            ItemRouting::Waits {
                again: false,
                to: Vec::new(),
                depth: 1,
                cut: None
            }
        );
        // The turn ends with no decision: the re-flag brings it again, the
        // second time. M5 (`docs/design-m5.md`, section 5.5): the re-flag
        // is in the finish, and the hub wakes the moderator for it.
        h.link.take();
        h.finish("lead", "a", DONE).await;
        let lead = h.id("lead").await;
        assert_eq!(h.link.take(), [lead]);
        h.post(&["lead"], "status?").await;
        let second = h.claim("lead", "b").await;
        assert_eq!(second.needs_routing, 1);
        assert_eq!(second.items.len(), 2);
        assert_eq!(second.items[0].seq, first.items[0].seq);
        assert_eq!(
            second.items[0].routing,
            ItemRouting::Waits {
                again: true,
                to: Vec::new(),
                depth: 1,
                cut: None
            }
        );
        h.finish("lead", "b", DONE).await;
        // The moderator redirects it with a reason.
        let lead = h.id("lead").await;
        h.hub
            .decide(
                PostOrigin::Member(lead),
                h.room.clone(),
                first.items[0].seq,
                DecisionDraft::Redirect {
                    to: vec!["reviewer".to_owned()],
                    reason: Some("you own correctness".to_owned()),
                },
            )
            .await
            .unwrap();
        let routed = h.claim("reviewer", "c").await;
        assert_eq!(routed.needs_routing, 0);
        assert_eq!(
            routed.items[0].routing,
            ItemRouting::RoutedBy {
                name: "lead".to_owned(),
                note: Some("you own correctness".to_owned()),
            }
        );
        // An addressed message has no label. (M5: `impl` also has the
        // decision notice of the redirect, before it.)
        h.post(&["impl"], "plain").await;
        assert_eq!(
            h.claim("impl", "d").await.items.last().unwrap().routing,
            ItemRouting::Plain
        );
    }

    #[tokio::test]
    async fn the_roster_line_names_the_moderator() {
        let h = Harness::new(&["lead", "impl"]).await;
        h.add("late").await;
        let roster = h.turn("impl", "a", DONE).await.roster.unwrap();
        // M5: the moderator row of the create comes after the agents.
        assert_eq!(names(&roster), ["impl", "lead", "human", "late"]);
        let moderators: Vec<&str> = roster
            .iter()
            .filter(|entry| entry.is_moderator)
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(moderators, ["lead"]);
        // A removed member leaves the roster line.
        let late = h.id("late").await;
        h.hub.remove_member(late).await.unwrap();
        let roster = h.turn("impl", "b", DONE).await.roster.unwrap();
        assert_eq!(names(&roster), ["impl", "lead", "human"]);
    }

    // ---- M5: the full prompts and the gate items (`docs/design-m5.md`,
    // sections 11.3 and 12.3) ----

    impl Harness {
        async fn edit_prompt(&self, name: &str, prompt: &str) {
            let id = self.id(name).await;
            let member = self.store.member(&id).await.unwrap().unwrap();
            let settings = crate::model::AgentSettings {
                prompt: prompt.to_owned(),
                ..member.agent_settings()
            };
            let expected = member.launch_preset();
            self.hub.edit_member(id, settings, expected).await.unwrap();
        }

        async fn member(&self, name: &str) -> crate::model::Member {
            let id = self.id(name).await;
            self.store.member(&id).await.unwrap().unwrap()
        }
    }

    /// The names and prompts of the entries that carry a prompt. Only the
    /// moderator gets a prompt (issue #428).
    fn prompts(batch: &TurnBatch) -> Vec<(String, String)> {
        batch
            .roster
            .iter()
            .flatten()
            .filter_map(|entry| Some((entry.name.clone(), entry.prompt.clone()?)))
            .collect()
    }

    /// The names and descriptions of the entries that are new for the
    /// reader (issue #428).
    fn abouts(batch: &TurnBatch) -> Vec<(String, String)> {
        batch
            .roster
            .iter()
            .flatten()
            .filter_map(|entry| Some((entry.name.clone(), entry.about.clone()?)))
            .collect()
    }

    fn pair(name: &str, prompt: &str) -> (String, String) {
        (name.to_owned(), prompt.to_owned())
    }

    impl Harness {
        async fn edit_about(&self, name: &str, about: &str) {
            let id = self.id(name).await;
            let member = self.store.member(&id).await.unwrap().unwrap();
            let settings = crate::model::AgentSettings {
                about: about.to_owned(),
                ..member.agent_settings()
            };
            let expected = member.launch_preset();
            self.hub.edit_member(id, settings, expected).await.unwrap();
        }
    }

    /// Acceptance of issue 1.3, changed by issue #428: after a prompt edit
    /// of B, the next input of A has the entry of B only, one time, with
    /// its description and no prompt. The moderator gets the prompt of B
    /// too. B gets its own prompt in the `[you]` block, not in its roster.
    #[tokio::test]
    async fn a_prompt_edit_reaches_each_other_agent_one_time() {
        let h = Harness::new(&["lead", "impl", "rev"]).await;
        let before = h.store.room(&h.room).await.unwrap().unwrap().roster_rev;
        h.edit_prompt("rev", "Review each change twice.").await;
        // A new prompt adds 1 to `roster_rev` and sets `roster_at`.
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        assert_eq!(room.roster_rev, before + 1);
        assert_eq!(h.member("rev").await.roster_at, room.roster_rev);
        // The update starts no turn.
        assert!(h.link.take().is_empty());

        let batch = h.turn("impl", "a", DONE).await;
        assert_eq!(abouts(&batch), [pair("rev", "")]);
        assert!(prompts(&batch).is_empty(), "{batch:?}");
        assert_eq!(h.turn("impl", "b", DONE).await.roster, None);
        // The moderator gets the same roster, and the prompt.
        let batch = h.turn("lead", "c", DONE).await;
        assert_eq!(abouts(&batch), [pair("rev", "")]);
        assert_eq!(prompts(&batch), [pair("rev", "Review each change twice.")]);
        // The editor itself: the `[you]` block, and no entry in its roster.
        let batch = h.turn("rev", "d", DONE).await;
        assert_eq!(
            batch.you.as_ref().map(|you| you.prompt.as_str()),
            Some("Review each change twice.")
        );
        assert!(prompts(&batch).is_empty(), "{batch:?}");
        assert!(abouts(&batch).is_empty(), "{batch:?}");
        // A change of a setting that is not the role, the description or
        // the prompt: no update.
        let id = h.id("impl").await;
        let member = h.store.member(&id).await.unwrap().unwrap();
        let settings = crate::model::AgentSettings {
            compact_threshold: if member.compact_threshold == 60 {
                70
            } else {
                60
            },
            ..member.agent_settings()
        };
        let expected = member.launch_preset();
        h.hub.edit_member(id, settings, expected).await.unwrap();
        assert_eq!(h.turn("rev", "e", DONE).await.roster, None);
    }

    /// Issue #428: a new description of B reaches each other agent one
    /// time, with the roster line. The moderator also gets the prompt of B.
    /// B itself gets no `[you]` block: its description is for the others,
    /// and its `prompt_rev` does not change.
    #[tokio::test]
    async fn a_description_edit_reaches_each_other_agent_one_time() {
        let h = Harness::new(&["lead", "impl", "rev"]).await;
        let before = h.store.room(&h.room).await.unwrap().unwrap().roster_rev;
        let prompt_rev = h.member("rev").await.prompt_rev;
        h.edit_about("rev", "Reviews each change. Does not write code.")
            .await;
        let room = h.store.room(&h.room).await.unwrap().unwrap();
        assert_eq!(room.roster_rev, before + 1);
        let rev = h.member("rev").await;
        assert_eq!(rev.roster_at, room.roster_rev);
        assert_eq!(rev.prompt_rev, prompt_rev);
        assert_eq!(rev.about, "Reviews each change. Does not write code.");
        assert!(h.link.take().is_empty());

        let batch = h.turn("impl", "a", DONE).await;
        assert!(batch.roster.is_some());
        assert_eq!(
            abouts(&batch),
            [pair("rev", "Reviews each change. Does not write code.")]
        );
        assert!(prompts(&batch).is_empty());
        assert_eq!(h.turn("impl", "b", DONE).await.roster, None);
        let batch = h.turn("lead", "c", DONE).await;
        assert_eq!(
            abouts(&batch),
            [pair("rev", "Reviews each change. Does not write code.")]
        );
        assert_eq!(prompts(&batch), [pair("rev", "")]);
        let batch = h.turn("rev", "d", DONE).await;
        assert_eq!(batch.you, None);
        assert!(abouts(&batch).is_empty(), "{batch:?}");
        // An empty description again: the others learn it.
        h.edit_about("rev", "").await;
        assert_eq!(abouts(&h.turn("impl", "e", DONE).await), [pair("rev", "")]);
    }

    /// A join is a change of the roster entry: each other agent gets the
    /// entry of the joiner one time, and the moderator its prompt. The
    /// joiner's card holds each entry, so its first delivery turn has none.
    #[tokio::test]
    async fn a_joiner_brings_its_prompt_to_each_other_agent() {
        let h = Harness::new(&["impl", "rev"]).await;
        h.add("late").await;
        let batch = h.turn("impl", "a", DONE).await;
        // `NewAgent` of the tests has an empty prompt and no description.
        assert_eq!(abouts(&batch), [pair("late", "")]);
        assert!(prompts(&batch).is_empty());
        assert_eq!(h.turn("late", "b", DONE).await.roster, None);
        assert_eq!(abouts(&h.turn("rev", "c", DONE).await), [pair("late", "")]);
        assert_eq!(
            prompts(&h.turn("lead", "d", DONE).await),
            [pair("late", "")]
        );
    }

    /// Two edits before the next turn of the reader: each changed entry
    /// comes, once, with its last text. The human never has a description
    /// or a prompt.
    #[tokio::test]
    async fn the_prompts_of_two_edits_come_together_in_roster_order() {
        let h = Harness::new(&["lead", "impl", "rev", "tester"]).await;
        h.edit_prompt("tester", "t1").await;
        h.edit_prompt("rev", "r1").await;
        h.edit_about("tester", "t2").await;
        let batch = h.turn("impl", "a", DONE).await;
        assert_eq!(abouts(&batch), [pair("rev", ""), pair("tester", "t2")]);
        assert!(prompts(&batch).is_empty());
        let human = batch
            .roster
            .unwrap()
            .into_iter()
            .find(|entry| entry.kind == MemberKind::Human)
            .unwrap();
        assert_eq!((human.about, human.prompt), (None, None));
        // The moderator: the prompts in roster order.
        let batch = h.turn("lead", "b", DONE).await;
        assert_eq!(prompts(&batch), [pair("rev", "r1"), pair("tester", "t1")]);
    }

    /// A retry with no attempt brings the entry again; a counted retry
    /// does not. A restart of the hub in the turn brings it again.
    #[tokio::test]
    async fn a_retry_with_no_attempt_or_a_restart_brings_the_prompt_again() {
        let mut h = Harness::new(&["impl", "rev"]).await;
        h.open_session("impl").await;
        h.edit_about("rev", "new").await;
        let first = h.turn("impl", "a", NO_ATTEMPT).await;
        assert_eq!(abouts(&first), [pair("rev", "new")]);
        let again = h.claim("impl", "b").await;
        assert_eq!(abouts(&again), [pair("rev", "new")]);
        h.restart().await;
        let after_crash = h.claim("impl", "c").await;
        assert_eq!(abouts(&after_crash), [pair("rev", "new")]);
        h.finish("impl", "c", COUNTED).await;
        assert_eq!(h.turn("impl", "d", DONE).await.roster, None);
    }

    /// After a compaction (`ResetSeen` with the revisions of the card), the
    /// next input carries each change of an entry since the card, also the
    /// ones that an earlier input already carried (PRD 8.4,
    /// "Re-injection").
    #[tokio::test]
    async fn after_reset_seen_the_input_has_each_prompt_change_since_the_card() {
        let h = Harness::new(&["lead", "impl", "rev", "tester"]).await;
        let card = h.seen("lead").await;
        h.edit_prompt("rev", "r1").await;
        assert_eq!(
            prompts(&h.turn("lead", "a", DONE).await),
            [pair("rev", "r1")]
        );
        h.edit_about("tester", "t1").await;
        assert_eq!(
            abouts(&h.turn("lead", "b", DONE).await),
            [pair("tester", "t1")]
        );
        let id = h.id("lead").await;
        h.hub.reset_seen(id, card).await.unwrap();
        let batch = h.turn("lead", "c", DONE).await;
        assert_eq!(prompts(&batch), [pair("rev", "r1"), pair("tester", "")]);
        assert_eq!(abouts(&batch), [pair("rev", ""), pair("tester", "t1")]);
        assert_eq!(h.turn("lead", "d", DONE).await.roster, None);
    }

    /// A steer claim carries no roster and no prompt (the M4 rule): the
    /// entry comes in the next delivery turn.
    #[tokio::test]
    async fn a_steer_batch_has_no_prompt() {
        let h = Harness::new(&["impl", "rev"]).await;
        h.edit_about("rev", "new").await;
        let draft = MessageDraft {
            to: vec!["impl".to_owned()],
            body: "now".to_owned(),
            kind: None,
            reply_to: None,
            urgent: true,
        };
        h.hub
            .post(
                PostOrigin::Human {
                    room: h.room.clone(),
                },
                draft,
            )
            .await
            .unwrap();
        let id = h.id("impl").await;
        let claim = h
            .hub
            .claim_urgent(id.clone(), InputId::from("s"))
            .await
            .unwrap();
        let Claim::Batch(steer) = claim else {
            panic!("an urgent claim: {claim:?}");
        };
        assert_eq!((steer.roster, steer.brief, steer.you), (None, None, None));
        h.finish("impl", "s", DONE).await;
        assert_eq!(
            abouts(&h.turn("impl", "a", DONE).await),
            [pair("rev", "new")]
        );
    }

    fn row(room: &RoomId, id: &str, name: &str, kind: MemberKind) -> crate::model::Member {
        crate::model::Member {
            about: String::new(),
            id: MemberId::from(id),
            room_id: room.clone(),
            name: name.to_owned(),
            kind,
            role: String::new(),
            is_moderator: false,
            provider: None,
            model: None,
            effort: None,
            prompt: format!("prompt of {name}"),
            permission_preset: None,
            launch_env: crate::model::LaunchEnv::Native,
            cwd: None,
            status: crate::model::MemberStatus::new(crate::model::MemberState::Idle),
            joined_seq: 0,
            removed_at: None,
            worktree_path: None,
            branch: None,
            catch_up: Default::default(),
            seen: ContextRevs::default(),
            context_policy: crate::model::ContextPolicy::Compact,
            compact_threshold: crate::model::DEFAULT_COMPACT_THRESHOLD,
            prompt_rev: 0,
            adopt_session: None,
            replace_count: 0,
            roster_at: 0,
        }
    }

    fn gate_rows(body: &str, to: &[&str]) -> (crate::model::Delivery, crate::model::Message) {
        let room = RoomId::from("r");
        let delivery = crate::model::Delivery {
            room_id: room.clone(),
            seq: 9,
            recipient: MemberId::from("lead"),
            state: crate::model::DeliveryState::Pending,
            attempts: 0,
            input_id: None,
            turn_id: None,
            needs_routing: true,
            reflagged: true,
            routed_by: None,
            route_note: None,
        };
        let message = crate::model::Message {
            room_id: room,
            seq: 9,
            from: MemberId::from("impl"),
            to: to.iter().map(|id| MemberId::from(*id)).collect(),
            kind: crate::model::MessageKind::Task,
            body: body.to_owned(),
            reply_to: None,
            depth: 4,
            urgent: false,
            routing_state: crate::model::RoutingState::NeedsRouting,
            sent_in_turn: None,
            created_at: 0,
        };
        (delivery, message)
    }

    /// `docs/design-m5.md`, section 11.3: a gate item names the members of
    /// `messages.to_json` in its order, with the human, the reader and a
    /// removed member marked, and its depth.
    #[test]
    fn a_gate_item_names_the_members_and_the_depth() {
        let room = RoomId::from("r");
        let mut lead = row(&room, "lead", "lead", MemberKind::Agent);
        lead.is_moderator = true;
        let mut gone = row(&room, "gone", "gone", MemberKind::Agent);
        gone.removed_at = Some(3);
        let roster = vec![
            row(&room, "h", "human", MemberKind::Human),
            lead.clone(),
            row(&room, "rev", "rev", MemberKind::Agent),
            gone,
        ];
        let (delivery, message) = gate_rows("body", &["rev", "h", "lead", "gone", "unknown"]);
        let (body, routing) = super::item_routing(&lead, &delivery, &message, &roster);
        assert_eq!(body, "body");
        let to = |name: &str, kind, you, removed| super::Addressee {
            name: name.to_owned(),
            kind,
            you,
            removed,
        };
        assert_eq!(
            routing,
            ItemRouting::Waits {
                again: true,
                to: vec![
                    to("rev", MemberKind::Agent, false, false),
                    to("human", MemberKind::Human, false, false),
                    to("lead", MemberKind::Agent, true, false),
                    to("gone", MemberKind::Agent, false, true),
                    to("unknown", MemberKind::Agent, false, false),
                ],
                depth: 4,
                cut: None,
            }
        );
        // No named member: `to nobody`.
        let (delivery, message) = gate_rows("body", &[]);
        let (_, routing) = super::item_routing(&lead, &delivery, &message, &roster);
        assert!(matches!(routing, ItemRouting::Waits { ref to, .. } if to.is_empty()));
    }

    /// The cut (`docs/design-m5.md`, section 11.3): only a gate item with
    /// more than `GATE_PREVIEW_BYTES` bytes, at the last character boundary
    /// at or before that size.
    #[test]
    fn the_cut_is_at_a_character_boundary_and_only_for_a_gate_item() {
        let room = RoomId::from("r");
        let lead = row(&room, "lead", "lead", MemberKind::Agent);
        let roster = vec![lead.clone()];
        let limit = GATE_PREVIEW_BYTES;
        let cases = [
            ("a".repeat(limit), None),
            ("a".repeat(limit + 1), Some(limit)),
            // A 2-byte character across the limit: the cut is before it.
            (
                format!("{}é{}", "a".repeat(limit - 1), "b".repeat(9)),
                Some(limit - 1),
            ),
            // A 4-byte character that ends at the limit stays.
            (format!("{}😀b", "a".repeat(limit - 4)), Some(limit)),
            // A 3-byte character with one byte before the limit.
            (
                format!("{}€{}", "a".repeat(limit - 1), "c".repeat(20)),
                Some(limit - 1),
            ),
        ];
        for (body, shown) in cases {
            let (delivery, message) = gate_rows(&body, &["lead"]);
            let (item_body, routing) = super::item_routing(&lead, &delivery, &message, &roster);
            let ItemRouting::Waits { cut, .. } = routing else {
                panic!("a gate item");
            };
            match shown {
                None => {
                    assert_eq!(cut, None);
                    assert_eq!(item_body, body);
                }
                Some(shown) => {
                    assert_eq!(
                        cut,
                        Some(super::Cut {
                            shown,
                            total: body.len()
                        })
                    );
                    assert_eq!(item_body, body[..shown]);
                    assert!(body.starts_with(&item_body));
                }
            }
            // The same body in a delivery that is not a gate item: no cut.
            let (mut plain, message) = gate_rows(&body, &["lead"]);
            plain.needs_routing = false;
            let (item_body, routing) = super::item_routing(&lead, &plain, &message, &roster);
            assert_eq!((item_body, routing), (body.clone(), ItemRouting::Plain));
            // A routed delivery: no cut.
            plain.routed_by = Some(MemberId::from("lead"));
            let (item_body, _) = super::item_routing(&lead, &plain, &message, &roster);
            assert_eq!(item_body, body);
        }
    }

    /// The hub path: a claim of the moderator gives the gate item with its
    /// depth and the cut body.
    #[tokio::test]
    async fn a_claimed_gate_item_is_cut_and_has_its_depth() {
        let h = Harness::new(&["lead", "impl"]).await;
        let body = format!("{}é tail", "x".repeat(GATE_PREVIEW_BYTES - 1));
        h.post_as("impl", &body).await;
        let batch = h.claim("lead", "a").await;
        assert_eq!(batch.needs_routing, 1);
        assert_eq!(batch.items[0].body, body[..GATE_PREVIEW_BYTES - 1]);
        assert_eq!(
            batch.items[0].routing,
            ItemRouting::Waits {
                again: false,
                to: Vec::new(),
                depth: 1,
                cut: Some(super::Cut {
                    shown: GATE_PREVIEW_BYTES - 1,
                    total: body.len(),
                }),
            }
        );
    }
}
