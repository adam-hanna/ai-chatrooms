//! The room lifecycle and the members of a room through the real hub (PRD F2,
//! F7; `docs/design-m2.md`, sections 5.6, 5.7 and 5.9; issue #218).
//!
//! Each test uses the real hub task and the real store on a temporary
//! database, a `RecordingSink` and a recording `SupervisorLink`. No test
//! needs a CLI or a network, and no test sleeps: the hub emits and signals
//! before it answers, so a test that has the answer sees the effects.

mod common;

use std::sync::{Arc, Mutex, PoisonError};

use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{Claim, HubError, HubHandle, PostOrigin, SupervisorLink, spawn_hub};
use ai_chatrooms::model::{
    CatchUp, CatchUpKind, ContextRevs, DeliveryState, HUMAN_MEMBER_NAME, InputId, Member, MemberId,
    MemberKind, MemberState, MemberView, Message, MessageDraft, MessageKind, NewAgent, NewMember,
    NewRoom, PauseReason, ProviderId, Room, RoomAction, RoomEventKind, RoomId, RoomPatch,
    RoomSettings, RoomState, RoomSummary, Route, RoutingState, Seq, SessionId, SessionOrigin,
    TurnId,
};
use ai_chatrooms::store::{DATABASE_FILE, InputOutcome, Store};
use ai_chatrooms::worktree::plan;

/// The text of the summary request, from its one source.
const SUMMARY_REQUEST: &str = include_str!("../templates/summary_request.txt");

/// A call of the hub to the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signal {
    Added(MemberId),
    Wake(MemberId),
    Stop(MemberId, bool),
}

#[derive(Default)]
struct RecordingLink {
    signals: Mutex<Vec<Signal>>,
}

impl RecordingLink {
    fn take(&self) -> Vec<Signal> {
        std::mem::take(&mut *self.signals.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn push(&self, signal: Signal) {
        self.signals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(signal);
    }
}

impl SupervisorLink for RecordingLink {
    fn member_added(&self, member: MemberId) {
        self.push(Signal::Added(member));
    }

    fn wake(&self, member: MemberId) {
        self.push(Signal::Wake(member));
    }

    fn stop_member(&self, member: MemberId, end_session: bool) {
        self.push(Signal::Stop(member, end_session));
    }
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    link: Arc<RecordingLink>,
    sink: Arc<RecordingSink>,
    hub: HubHandle,
}

/// The moderator of a room of [`Harness::spec`] with no marked agent.
const MODERATOR: &str = "moderator";

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let writer = store.take_hub_writer().unwrap();
        let link = Arc::new(RecordingLink::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, _task) = spawn_hub(
            writer,
            store.clone(),
            Arc::clone(&link) as Arc<dyn SupervisorLink>,
            Arc::clone(&sink) as Arc<dyn EventSink>,
        );
        Self {
            dir,
            store,
            link,
            sink,
            hub,
        }
    }

    /// A harness with a running room of an earlier version with these
    /// agents and no moderator: the rows of the M4 hub
    /// (`common::earlier`), written before the hub starts.
    async fn earlier(agents: &[&str]) -> (Self, Room) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let mut writer = store.take_hub_writer().unwrap();
        let spec = NewRoom {
            full_auto: false,
            name: "earlier".into(),
            brief: "the first brief".into(),
            repo_path: dir.path().to_str().unwrap().to_owned(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: agents.iter().map(|name| agent(name)).collect(),
            moderator: None,
        };
        let room = common::earlier::earlier_room(&mut writer, spec, 1).await;
        writer.recover().await.unwrap();
        let link = Arc::new(RecordingLink::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, _task) = spawn_hub(
            writer,
            store.clone(),
            Arc::clone(&link) as Arc<dyn SupervisorLink>,
            Arc::clone(&sink) as Arc<dyn EventSink>,
        );
        hub.ready().await.unwrap();
        let h = Self {
            dir,
            store,
            link,
            sink,
            hub,
        };
        let room = h.room_row(&room.id).await;
        (h, room)
    }

    fn repo(&self) -> String {
        self.dir.path().to_str().unwrap().to_owned()
    }

    /// A spec with these agents. `moderator` names the agent that moves
    /// to `moderator` (`NewRoom::upgraded`). M5 (`docs/design-m5.md`,
    /// section 13.1): each room has a moderator, so with `None` the room
    /// gets the moderator [`MODERATOR`].
    fn spec(&self, agents: &[&str], moderator: Option<&str>) -> NewRoom {
        let spec = NewRoom {
            full_auto: false,
            name: "billing".into(),
            brief: "the first brief".into(),
            repo_path: self.repo(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: agents
                .iter()
                .map(|name| NewAgent {
                    is_moderator: moderator == Some(*name),
                    ..agent(name)
                })
                .collect(),
            moderator: None,
        };
        let mut spec = spec.upgraded();
        if spec.moderator.is_none() {
            spec.moderator = NewRoom {
                agents: vec![NewAgent {
                    is_moderator: true,
                    ..agent(MODERATOR)
                }],
                ..spec.clone()
            }
            .upgraded()
            .moderator;
        }
        spec
    }

    /// Makes a room and forgets its events and signals.
    async fn room_with(&self, spec: NewRoom) -> Room {
        let snapshot = self.hub.create_room(spec).await.unwrap();
        self.sink.take();
        self.link.take();
        self.room_row(&snapshot.room.id).await
    }

    async fn room(&self, agents: &[&str]) -> Room {
        self.room_with(self.spec(agents, None)).await
    }

    async fn room_row(&self, id: &RoomId) -> Room {
        self.store.room(id).await.unwrap().unwrap()
    }

    async fn members(&self, room: &Room) -> Vec<Member> {
        self.store.members(&room.id).await.unwrap()
    }

    async fn member(&self, room: &Room, name: &str) -> Member {
        self.members(room)
            .await
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
    }

    async fn id(&self, room: &Room, name: &str) -> MemberId {
        self.member(room, name).await.id
    }

    /// The IDs of the active agents, in roster order.
    async fn agent_ids(&self, room: &Room) -> Vec<MemberId> {
        self.members(room)
            .await
            .into_iter()
            .filter(|m| m.kind == MemberKind::Agent && m.removed_at.is_none())
            .map(|m| m.id)
            .collect()
    }

    async fn post(&self, room: &Room, to: &[&str], body: &str) -> Seq {
        self.hub
            .post(
                PostOrigin::Human {
                    room: room.id.clone(),
                },
                draft(to, body),
            )
            .await
            .unwrap()
            .seq
    }

    async fn act(&self, room: &Room, action: RoomAction) -> Result<RoomSummary, HubError> {
        self.hub.set_room_state(room.id.clone(), action).await
    }

    async fn claim(&self, room: &Room, name: &str, input: &str) -> Claim {
        let id = self.id(room, name).await;
        self.hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
    }

    async fn finish(&self, room: &Room, name: &str, input: &str, outcome: InputOutcome) {
        let id = self.id(room, name).await;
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

    async fn message(&self, room: &Room, seq: Seq) -> Message {
        let mut messages = self
            .store
            .messages(&room.id, Some(seq - 1), 1, None)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);
        messages.remove(0)
    }

    async fn delivery_state(&self, room: &Room, seq: Seq, name: &str) -> DeliveryState {
        let id = self.id(room, name).await;
        self.store
            .deliveries(&room.id, seq)
            .await
            .unwrap()
            .into_iter()
            .find(|delivery| delivery.recipient == id)
            .unwrap()
            .state
    }

    async fn room_events(&self, room: &Room) -> Vec<RoomEventKind> {
        self.store
            .room_events(&room.id, None, 200)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// The room events emitted since the last `take` of the sink, and the
    /// other events.
    fn take_events(&self) -> Vec<UiEvent> {
        self.sink.take()
    }
}

fn agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.into(),
        role: format!("the role of {name}"),
        provider: ProviderId::from("test-provider"),
        model: None,
        effort: None,
        prompt: String::new(),
        is_moderator: false,
        worktree: false,
        permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

fn joiner(name: &str, kind: CatchUpKind, count: u32) -> NewMember {
    NewMember {
        agent: agent(name),
        catch_up: CatchUp { kind, count },
        adopt: None,
    }
}

fn draft(to: &[&str], body: &str) -> MessageDraft {
    MessageDraft {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        body: body.into(),
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

fn room_events_of(events: &[UiEvent]) -> Vec<RoomEventKind> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => Some(view.kind.clone()),
            _ => None,
        })
        .collect()
}

fn room_changes(events: &[UiEvent]) -> Vec<RoomSummary> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomChanged(summary) => Some(summary.clone()),
            _ => None,
        })
        .collect()
}

fn member_changes(events: &[UiEvent]) -> Vec<MemberView> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) => Some(view.clone()),
            _ => None,
        })
        .collect()
}

fn retry(count_attempt: bool) -> InputOutcome {
    InputOutcome::Retry { count_attempt }
}

// ----- Room state (design-m2 5.6) -----

/// The state of a room before the action.
#[derive(Debug, Clone, Copy)]
enum Before {
    Running,
    Paused,
    Closed,
}

async fn room_in(h: &Harness, from: Before) -> Room {
    let room = h.room(&["impl", "review"]).await;
    match from {
        Before::Running => {}
        Before::Paused => {
            h.act(&room, RoomAction::Pause).await.unwrap();
        }
        Before::Closed => {
            h.act(&room, RoomAction::Close).await.unwrap();
        }
    }
    h.take_events();
    h.link.take();
    h.room_row(&room.id).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_action_from_each_state_gives_the_new_state_the_event_and_the_signals() {
    let froms = [Before::Running, Before::Paused, Before::Closed];
    let actions = [
        RoomAction::Pause,
        RoomAction::Resume,
        RoomAction::Close,
        RoomAction::Reopen,
    ];
    for from in froms {
        for action in actions {
            let h = Harness::new().await;
            let room = room_in(&h, from).await;
            let agents = h.agent_ids(&room).await;
            let expected = match (from, action) {
                (Before::Running, RoomAction::Pause) => Some((
                    RoomState::Paused,
                    RoomEventKind::Paused {
                        reason: PauseReason::Human,
                    },
                    Vec::new(),
                )),
                (Before::Paused, RoomAction::Resume) => Some((
                    RoomState::Running,
                    RoomEventKind::Resumed,
                    agents.iter().cloned().map(Signal::Wake).collect(),
                )),
                (Before::Running | Before::Paused, RoomAction::Close) => Some((
                    RoomState::Closed,
                    RoomEventKind::Closed,
                    agents
                        .iter()
                        .cloned()
                        .map(|id| Signal::Stop(id, false))
                        .collect(),
                )),
                (Before::Closed, RoomAction::Reopen) => Some((
                    RoomState::Running,
                    RoomEventKind::Reopened,
                    agents.iter().cloned().map(Signal::Added).collect(),
                )),
                _ => None,
            };
            let result = h.act(&room, action).await;
            let events = h.take_events();
            let signals = h.link.take();
            let case = format!("{action:?} from {from:?}");
            match expected {
                Some((state, kind, expected_signals)) => {
                    let summary = result.unwrap_or_else(|e| panic!("{case}: {e:?}"));
                    assert_eq!(summary.state, state, "{case}");
                    let row = h.room_row(&room.id).await;
                    assert_eq!(row.state, state, "{case}");
                    let reason = (state == RoomState::Paused).then_some(PauseReason::Human);
                    assert_eq!(row.pause_reason, reason, "{case}");
                    assert_eq!(summary.pause_reason, reason, "{case}");
                    assert_eq!(room_events_of(&events), vec![kind.clone()], "{case}");
                    assert_eq!(h.room_events(&room).await.last(), Some(&kind), "{case}");
                    let changed = room_changes(&events);
                    assert_eq!(changed.last(), Some(&summary), "{case}");
                    assert_eq!(signals, expected_signals, "{case}");
                }
                None => {
                    match result {
                        Err(HubError::InvalidRoomState { state }) => {
                            assert_eq!(state, room.state, "{case}");
                        }
                        other => panic!("{case}: {other:?}"),
                    }
                    assert!(events.is_empty(), "{case}: {events:?}");
                    assert!(signals.is_empty(), "{case}: {signals:?}");
                    assert_eq!(h.room_row(&room.id).await.state, room.state, "{case}");
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_room_takes_posts_and_resume_wakes_each_active_agent() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review", "gone"]).await;
    let gone = h.id(&room, "gone").await;
    h.hub.remove_member(gone.clone()).await.unwrap();
    h.act(&room, RoomAction::Pause).await.unwrap();
    h.take_events();
    h.link.take();

    // A paused room keeps the routing rules: the post makes a delivery and
    // wakes. The claim holds it (#220).
    let seq = h.post(&room, &["impl"], "work while paused").await;
    assert_eq!(
        h.delivery_state(&room, seq, "impl").await,
        DeliveryState::Pending
    );
    let impl_id = h.id(&room, "impl").await;
    assert_eq!(h.link.take(), vec![Signal::Wake(impl_id.clone())]);

    h.act(&room, RoomAction::Resume).await.unwrap();
    let review = h.id(&room, "review").await;
    // The removed agent gets no wake. M5: the moderator is an active agent,
    // and its row comes after the agents of the spec.
    let moderator = h.id(&room, MODERATOR).await;
    assert_eq!(
        h.link.take(),
        vec![
            Signal::Wake(impl_id),
            Signal::Wake(review),
            Signal::Wake(moderator)
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_is_refused_while_the_turn_budget_is_used() {
    let h = Harness::new().await;
    let mut spec = h.spec(&["impl"], None);
    spec.settings.turn_budget = Some(1);
    let room = h.room_with(spec).await;
    h.post(&room, &["impl"], "one turn").await;
    assert!(h.claim(&room, "impl", "in-1").await.is_batch());
    h.finish(&room, "impl", "in-1", InputOutcome::Done).await;
    assert_eq!(h.room_row(&room.id).await.turns_used, 1);
    // The claim gate of #220 can pause the room itself; else the human does.
    if h.room_row(&room.id).await.state == RoomState::Running {
        h.act(&room, RoomAction::Pause).await.unwrap();
    }
    h.take_events();
    h.link.take();

    match h.act(&room, RoomAction::Resume).await {
        Err(HubError::TurnBudgetReached { budget }) => assert_eq!(budget, 1),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.room_row(&room.id).await.state, RoomState::Paused);
    assert!(h.link.take().is_empty());

    // A higher budget permits the resume.
    let settings = RoomSettings {
        turn_budget: Some(2),
        ..RoomSettings::default()
    };
    h.hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: None,
                settings: Some(settings),
            },
        )
        .await
        .unwrap();
    let summary = h.act(&room, RoomAction::Resume).await.unwrap();
    assert_eq!(summary.state, RoomState::Running);
    assert_eq!(summary.pause_reason, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_then_reopen_keeps_the_sessions_and_the_pending_deliveries() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review"]).await;
    let impl_id = h.id(&room, "impl").await;
    let review = h.id(&room, "review").await;
    let sessions = h.store.supervisor();
    for id in [&impl_id, &review] {
        sessions
            .open_session(
                id,
                &SessionId(format!("vendor-{id}")),
                SessionOrigin::Started,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
    }
    let seq = h.post(&room, &["impl"], "for after the reopen").await;
    h.link.take();

    h.act(&room, RoomAction::Close).await.unwrap();
    // M5: the close also stops the moderator, the last agent row.
    let moderator = h.id(&room, MODERATOR).await;
    assert_eq!(
        h.link.take(),
        vec![
            Signal::Stop(impl_id.clone(), false),
            Signal::Stop(review.clone(), false),
            Signal::Stop(moderator.clone(), false)
        ]
    );
    // A closed room refuses each post (rule 1).
    let refused = h
        .hub
        .post(
            PostOrigin::Human {
                room: room.id.clone(),
            },
            draft(&["impl"], "closed"),
        )
        .await;
    assert!(matches!(refused, Err(HubError::RoomClosed)), "{refused:?}");
    h.take_events();

    let summary = h.act(&room, RoomAction::Reopen).await.unwrap();
    assert_eq!(summary.state, RoomState::Running);
    assert_eq!(
        h.link.take(),
        vec![
            Signal::Added(impl_id.clone()),
            Signal::Added(review.clone()),
            Signal::Added(moderator.clone())
        ]
    );
    // The session rows stay open, so the actors resume them (PRD F7).
    for id in [&impl_id, &review] {
        let open = sessions.open_session_of(id).await.unwrap();
        assert!(open.is_some_and(|row| row.ended_at.is_none()), "{id}");
    }
    // Each agent is `starting` again, and the UI sees it with its count.
    for member in h.members(&room).await {
        if member.kind == MemberKind::Agent {
            assert_eq!(member.status.state, MemberState::Starting);
        }
    }
    let changed = member_changes(&h.take_events());
    // The two agents and the moderator.
    assert_eq!(changed.len(), 3);
    assert!(
        changed
            .iter()
            .all(|view| view.state == MemberState::Starting)
    );
    let pending_of_impl = changed.iter().find(|view| view.id == impl_id).unwrap();
    assert_eq!(pending_of_impl.pending_deliveries, 1);
    // The pending delivery waited and comes after the reopen.
    assert_eq!(
        h.delivery_state(&room, seq, "impl").await,
        DeliveryState::Pending
    );
    assert!(h.claim(&room, "impl", "in-1").await.is_batch());
}

// ----- Add (design-m2 5.7) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_writes_the_member_its_join_and_its_revisions() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    h.post(&room, &["impl"], "before the join").await;
    h.take_events();
    h.link.take();
    let before = h.room_row(&room.id).await;

    let view = h
        .hub
        .add_member(
            room.id.clone(),
            joiner("docs", CatchUpKind::LastMessages, 5),
        )
        .await
        .unwrap();
    let after = h.room_row(&room.id).await;
    assert_eq!(after.roster_rev, before.roster_rev + 1);
    let docs = h.member(&room, "docs").await;
    assert_eq!(view.id, docs.id);
    assert_eq!(docs.joined_seq, before.next_seq);
    assert_eq!(view.joined_seq, before.next_seq);
    assert_eq!(
        docs.seen,
        ContextRevs {
            roster: after.roster_rev,
            brief: after.brief_rev,
            prompt: 0,
        }
    );
    assert_eq!(
        docs.catch_up,
        CatchUp {
            kind: CatchUpKind::LastMessages,
            count: 5
        }
    );
    assert_eq!(docs.status.state, MemberState::Starting);
    assert_eq!(docs.cwd.as_deref(), Some(h.repo().as_str()));
    assert_eq!(docs.worktree_path, None);

    let events = h.take_events();
    assert_eq!(
        room_events_of(&events),
        vec![RoomEventKind::MemberJoined {
            member: docs.id.clone(),
            catch_up: CatchUpKind::LastMessages,
            adopted: false,
        }]
    );
    assert!(member_changes(&events).contains(&view));
    // Joining starts no turn for the other agents.
    assert_eq!(h.link.take(), vec![Signal::Added(docs.id)]);
    // No message: a join is a room event (decision 7).
    assert_eq!(after.next_seq, before.next_seq);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_with_a_worktree_writes_the_planned_path_and_branch() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    let mut member = joiner("docs", CatchUpKind::None, 0);
    member.agent.worktree = true;
    let view = h.hub.add_member(room.id.clone(), member).await.unwrap();

    let planned = plan(&h.repo(), &room.name, &room.id, "docs", None);
    let path = planned.path.to_string_lossy().into_owned();
    let docs = h.member(&room, "docs").await;
    assert_eq!(docs.worktree_path.as_deref(), Some(path.as_str()));
    assert_eq!(docs.branch.as_deref(), Some(planned.branch.as_str()));
    assert_eq!(docs.cwd.as_deref(), Some(path.as_str()));
    assert_eq!(view.worktree_path.as_deref(), Some(path.as_str()));
    assert_eq!(view.cwd.as_deref(), Some(path.as_str()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn add_refuses_a_closed_room_a_removed_name_a_second_moderator_and_a_summary_with_no_moderator()
 {
    let h = Harness::new().await;
    let room = h.room_with(h.spec(&["lead", "impl"], Some("lead"))).await;
    let impl_id = h.id(&room, "impl").await;
    h.hub.remove_member(impl_id).await.unwrap();
    let before = h.room_row(&room.id).await;

    let refused = |result: Result<MemberView, HubError>| match result {
        Err(HubError::InvalidRoom(text)) => text,
        other => panic!("{other:?}"),
    };
    let text = refused(
        h.hub
            .add_member(room.id.clone(), joiner("impl", CatchUpKind::None, 0))
            .await,
    );
    assert!(
        text.contains("a removed agent of this room had the name"),
        "{text}"
    );

    let mut second = joiner("lead2", CatchUpKind::None, 0);
    second.agent.is_moderator = true;
    let text = refused(h.hub.add_member(room.id.clone(), second).await);
    assert!(text.contains("at most one moderator"), "{text}");

    // A room with no moderator (M5: only a room of an earlier version): no
    // moderator summary.
    let (earlier, other) = Harness::earlier(&["impl"]).await;
    let text = refused(
        earlier
            .hub
            .add_member(
                other.id.clone(),
                joiner("docs", CatchUpKind::ModeratorSummary, 0),
            )
            .await,
    );
    assert!(text.contains("needs a moderator"), "{text}");

    // A closed room takes no new agent.
    h.act(&room, RoomAction::Close).await.unwrap();
    match h
        .hub
        .add_member(room.id.clone(), joiner("docs", CatchUpKind::None, 0))
        .await
    {
        Err(HubError::InvalidRoomState { state }) => assert_eq!(state, RoomState::Closed),
        other => panic!("{other:?}"),
    }
    let after = h.room_row(&room.id).await;
    assert_eq!(after.roster_rev, before.roster_rev);
    assert!(
        h.members(&room)
            .await
            .iter()
            .all(|m| m.name != "docs" && m.name != "lead2")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_13th_agent_is_refused() {
    let h = Harness::new().await;
    // M5 (`docs/design-m5.md`, section 13.1): the moderator counts as one of
    // the 12 agents of `AddMember`, so 11 agents and the moderator fill the
    // room.
    let names: Vec<String> = (1..=11).map(|n| format!("a{n}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let room = h.room(&refs).await;
    match h
        .hub
        .add_member(room.id.clone(), joiner("a13", CatchUpKind::None, 0))
        .await
    {
        Err(HubError::InvalidRoom(text)) => {
            assert!(
                text.starts_with("the room has 12 agents; the limit is 12"),
                "{text}"
            );
        }
        other => panic!("{other:?}"),
    }
    // A removed agent frees its place.
    let first = h.id(&room, "a1").await;
    h.hub.remove_member(first).await.unwrap();
    h.hub
        .add_member(room.id.clone(), joiner("a13", CatchUpKind::None, 0))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_moderator_summary_is_a_system_message_from_the_human_to_the_moderator() {
    let h = Harness::new().await;
    let room = h.room_with(h.spec(&["lead", "impl"], Some("lead"))).await;
    h.post(&room, &["impl"], "context").await;
    h.take_events();
    h.link.take();
    let next = h.room_row(&room.id).await.next_seq;

    h.hub
        .add_member(
            room.id.clone(),
            joiner("docs", CatchUpKind::ModeratorSummary, 0),
        )
        .await
        .unwrap();
    let docs = h.member(&room, "docs").await;
    let lead = h.id(&room, "lead").await;
    let human = h.id(&room, HUMAN_MEMBER_NAME).await;
    // The request is after the join: it is not in the catch-up.
    assert_eq!(docs.joined_seq, next);
    assert_eq!(docs.catch_up.kind, CatchUpKind::ModeratorSummary);

    let message = h.message(&room, next).await;
    assert_eq!(message.kind, MessageKind::System);
    assert_eq!(message.from, human);
    assert_eq!(message.to, vec![lead.clone()]);
    assert_eq!(message.depth, 0);
    assert_eq!(message.routing_state, RoutingState::Addressed);
    assert_eq!(
        message.body,
        SUMMARY_REQUEST.trim_end().replace("{name}", "docs")
    );
    assert!(message.body.contains("send(to: [\"docs\"])"));
    assert_eq!(
        h.delivery_state(&room, next, "lead").await,
        DeliveryState::Pending
    );

    let events = h.take_events();
    assert!(events.iter().any(|event| matches!(
        event,
        UiEvent::MessageAppended(view) if view.seq == next
    )));
    let lead_view = member_changes(&events)
        .into_iter()
        .find(|view| view.id == lead)
        .unwrap();
    assert_eq!(lead_view.pending_deliveries, 1);
    // The new agent starts, then the moderator wakes.
    assert_eq!(
        h.link.take(),
        vec![Signal::Added(docs.id), Signal::Wake(lead)]
    );
}

// ----- Remove (design-m2 5.7) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_fails_the_pending_deliveries_with_failed_for_and_stops_the_session() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review"]).await;
    let impl_id = h.id(&room, "impl").await;
    let review = h.id(&room, "review").await;
    // Seq 1: `review` fails it first, so `failedFor` keeps both.
    let first = h.post(&room, &["impl", "review"], "to both").await;
    for n in 0..3 {
        let input = format!("r-{n}");
        assert!(h.claim(&room, "review", &input).await.is_batch());
        h.finish(&room, "review", &input, retry(true)).await;
    }
    assert_eq!(
        h.delivery_state(&room, first, "review").await,
        DeliveryState::Failed
    );
    let second = h.post(&room, &["impl"], "only impl").await;
    let before = h.room_row(&room.id).await;
    h.take_events();
    h.link.take();

    h.hub.remove_member(impl_id.clone()).await.unwrap();

    for seq in [first, second] {
        assert_eq!(
            h.delivery_state(&room, seq, "impl").await,
            DeliveryState::Failed
        );
    }
    let removed = h.member(&room, "impl").await;
    assert!(removed.removed_at.is_some());
    assert_eq!(h.room_row(&room.id).await.roster_rev, before.roster_rev + 1);

    let events = h.take_events();
    let failed: Vec<(Seq, Vec<MemberId>)> = events
        .iter()
        .filter_map(|event| match event {
            UiEvent::MessageAppended(view) => Some((view.seq, view.failed_for.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(failed.len(), 2, "{failed:?}");
    let mut of_first = failed[0].1.clone();
    of_first.sort();
    let mut both = vec![impl_id.clone(), review.clone()];
    both.sort();
    assert_eq!(failed[0].0, first);
    assert_eq!(of_first, both);
    assert_eq!(failed[1], (second, vec![impl_id.clone()]));
    assert_eq!(
        room_events_of(&events),
        vec![RoomEventKind::MemberLeft {
            member: impl_id.clone()
        }]
    );
    let view = member_changes(&events)
        .into_iter()
        .find(|view| view.id == impl_id)
        .unwrap();
    assert!(view.removed);
    assert_eq!(h.link.take(), vec![Signal::Stop(impl_id.clone(), true)]);

    // A removed member gets nothing and cannot be removed again.
    assert_eq!(h.claim(&room, "impl", "late").await, Claim::Nothing);
    match h.hub.remove_member(impl_id.clone()).await {
        Err(HubError::MemberNotFound(id)) => assert_eq!(id, impl_id),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_turn_of_a_removed_member_ends_with_its_delivery_failed() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review"]).await;
    let impl_id = h.id(&room, "impl").await;
    let seq = h.post(&room, &["impl"], "in a turn").await;
    assert!(h.claim(&room, "impl", "in-1").await.is_batch());

    h.hub.remove_member(impl_id.clone()).await.unwrap();
    // The delivery in the turn stays until the stop finishes the input.
    assert_eq!(
        h.delivery_state(&room, seq, "impl").await,
        DeliveryState::InTurn
    );
    h.take_events();

    // The stop of the actor returns its input with no attempt counted.
    h.finish(&room, "impl", "in-1", retry(false)).await;
    assert_eq!(
        h.delivery_state(&room, seq, "impl").await,
        DeliveryState::Failed
    );
    let failed_for = h
        .take_events()
        .into_iter()
        .find_map(|event| match event {
            UiEvent::MessageAppended(view) if view.seq == seq => Some(view.failed_for),
            _ => None,
        })
        .unwrap();
    assert_eq!(failed_for, vec![impl_id]);
}

/// Remove is permitted in each room state (`docs/design-m2.md`, section
/// 13). Review of PR #239, P3-1.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_in_a_closed_room_fails_the_pending_deliveries_and_reopen_skips_the_member() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review"]).await;
    let impl_id = h.id(&room, "impl").await;
    let review = h.id(&room, "review").await;
    let seq = h.post(&room, &["impl"], "for impl").await;
    h.act(&room, RoomAction::Close).await.unwrap();
    let before = h.room_row(&room.id).await;
    h.take_events();
    h.link.take();

    h.hub.remove_member(impl_id.clone()).await.unwrap();

    assert_eq!(
        h.delivery_state(&room, seq, "impl").await,
        DeliveryState::Failed
    );
    assert!(h.member(&room, "impl").await.removed_at.is_some());
    let after = h.room_row(&room.id).await;
    assert_eq!(after.state, RoomState::Closed);
    assert_eq!(after.roster_rev, before.roster_rev + 1);
    let events = h.take_events();
    assert_eq!(
        room_events_of(&events),
        vec![RoomEventKind::MemberLeft {
            member: impl_id.clone()
        }]
    );
    let failed_for = events
        .iter()
        .find_map(|event| match event {
            UiEvent::MessageAppended(view) if view.seq == seq => Some(view.failed_for.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(failed_for, vec![impl_id.clone()]);
    assert_eq!(h.link.take(), vec![Signal::Stop(impl_id.clone(), true)]);

    // Reopen starts only the agents that stay: M5 adds the moderator.
    h.act(&room, RoomAction::Reopen).await.unwrap();
    let moderator = h.id(&room, MODERATOR).await;
    assert_eq!(
        h.link.take(),
        vec![Signal::Added(review.clone()), Signal::Added(moderator)]
    );
    assert_eq!(h.claim(&room, "impl", "late").await, Claim::Nothing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_human_cannot_be_removed() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    let human = h.id(&room, HUMAN_MEMBER_NAME).await;
    let result = h.hub.remove_member(human).await;
    assert!(
        matches!(result, Err(HubError::InvalidArguments(_))),
        "{result:?}"
    );
    assert!(h.link.take().is_empty());
}

/// M5 (`docs/design-m5.md`, section 13.1): the moderator is never removed.
/// The remove is `ModeratorRequired`, stops nobody, and the room keeps its
/// moderator. The M2 rules of a removed moderator (the room has none, and
/// each undecided message goes to the human) apply now only to a room of an
/// earlier version: `tests/hub_gate_post.rs`,
/// `rule_7_with_no_moderator_a_message_of_an_agent_to_another_agent_needs_the_human`,
/// and `tests/hub_moderator.rs`, `a_room_of_an_earlier_version_with_no_moderator_runs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_moderator_is_never_removed_and_the_room_keeps_it() {
    let h = Harness::new().await;
    let room = h.room_with(h.spec(&["lead", "impl"], Some("lead"))).await;
    let lead = h.id(&room, "lead").await;
    let result = h.hub.remove_member(lead.clone()).await;
    assert!(
        matches!(result, Err(HubError::ModeratorRequired)),
        "{result:?}"
    );
    assert!(h.link.take().is_empty());
    assert!(h.take_events().is_empty());
    assert!(h.member(&room, "lead").await.removed_at.is_none());
}

// ----- Room settings (design-m2 5.5, 5.6) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_setting_out_of_range_gives_invalid_settings_and_writes_nothing() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    let settings = RoomSettings {
        depth_cap: Some(0),
        ..RoomSettings::default()
    };
    let result = h
        .hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: Some("a new brief".into()),
                settings: Some(settings),
            },
        )
        .await;
    match result {
        Err(HubError::InvalidSettings(text)) => {
            assert!(text.starts_with("depthCap must be 1 to 100"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    let row = h.room_row(&room.id).await;
    assert_eq!(row.brief, room.brief);
    assert_eq!(row.brief_rev, room.brief_rev);
    assert!(h.take_events().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_brief_adds_brief_rev_and_new_settings_wake_each_agent() {
    let h = Harness::new().await;
    let room = h.room(&["impl", "review"]).await;

    let summary = h
        .hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: Some("the second brief".into()),
                settings: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(summary.brief, "the second brief");
    let row = h.room_row(&room.id).await;
    assert_eq!(row.brief_rev, room.brief_rev + 1);
    let events = h.take_events();
    assert_eq!(room_events_of(&events), vec![RoomEventKind::BriefChanged]);
    assert_eq!(room_changes(&events).last(), Some(&summary));
    // A brief change starts no turn.
    assert!(h.link.take().is_empty());

    // The same brief again is no change.
    h.hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: Some("the second brief".into()),
                settings: Some(RoomSettings::default()),
            },
        )
        .await
        .unwrap();
    assert_eq!(h.room_row(&room.id).await.brief_rev, row.brief_rev);
    assert!(h.take_events().is_empty());

    let settings = RoomSettings {
        depth_cap: Some(4),
        ..RoomSettings::default()
    };
    let summary = h
        .hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: None,
                settings: Some(settings),
            },
        )
        .await
        .unwrap();
    assert_eq!(summary.settings, settings);
    assert_eq!(h.room_row(&room.id).await.settings, settings);
    assert_eq!(
        room_events_of(&h.take_events()),
        vec![RoomEventKind::SettingsChanged]
    );
    let agents = h.agent_ids(&room).await;
    assert_eq!(
        h.link.take(),
        agents.into_iter().map(Signal::Wake).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_closed_room_refuses_a_settings_change() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    h.act(&room, RoomAction::Close).await.unwrap();
    let result = h
        .hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: Some("late".into()),
                settings: None,
            },
        )
        .await;
    assert!(
        matches!(
            result,
            Err(HubError::InvalidRoomState {
                state: RoomState::Closed
            })
        ),
        "{result:?}"
    );
}

// ----- Read seq (design-m2 5.9) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mark_read_never_moves_back_and_never_past_the_last_message() {
    let h = Harness::new().await;
    let room = h.room(&["impl"]).await;
    for n in 0..3 {
        h.post(&room, &["impl"], &format!("message {n}")).await;
    }
    h.take_events();

    h.hub.mark_read(room.id.clone(), 2).await.unwrap();
    assert_eq!(h.room_row(&room.id).await.read_seq, 2);
    let changed = room_changes(&h.take_events());
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].read_seq, 2);

    // Back: no change and no event.
    h.hub.mark_read(room.id.clone(), 1).await.unwrap();
    assert_eq!(h.room_row(&room.id).await.read_seq, 2);
    assert!(h.take_events().is_empty());

    // Past the last message: the last message.
    h.hub.mark_read(room.id.clone(), 99).await.unwrap();
    assert_eq!(h.room_row(&room.id).await.read_seq, 3);
    assert_eq!(room_changes(&h.take_events())[0].read_seq, 3);

    match h.hub.mark_read(RoomId::from("no-such-room"), 1).await {
        Err(HubError::RoomNotFound(_)) => {}
        other => panic!("{other:?}"),
    }
}
