//! The gate, part 1, through the real hub (`docs/design-m5.md`, sections
//! 4.1, 4.2, 5.1 and 16; issue 1.1).
//!
//! Each test runs the real hub task on a temporary database with a manual
//! wall clock that the hub and the store
//! share, a recording `SupervisorLink` and a recording event sink. The test
//! plays the supervisor: it claims and finishes inputs through the public
//! API. No test needs a CLI, and no rule of the gate reads the supervisor or
//! a driver: the link records only the wakes.
//!
//! A room with a moderator gets it from `NewRoom.moderator` (section 13.2).
//! A room with no moderator (a room of an earlier version, rule 7) has the
//! rows of the M4 hub (`common::earlier`), written before the hub starts.
//!
//! The pure rules have their own tests in `src/hub/routing.rs` (the
//! `rule_N_…` tests of each sender and recipient set, and the routing
//! property) and in `src/hub/guardrails.rs`.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::clock::{SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, HubOptions, PostOrigin, SupervisorLink, spawn_hub_with,
};
use ai_chatrooms::model::{
    DecisionDraft, Delivery, DeliveryState, Hold, HoldReason, InputId, Member, MemberId,
    MemberState, MemberStatus, MessageDraft, MessageKind, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionPreset, PostReceipt, ProviderId, Room, RoomAction,
    RoomEventKind, RoomSettings, RoutingState, Seq, SessionId, SessionOrigin, TurnId, TurnTrigger,
    UnixMillis, WaitReason,
};
use ai_chatrooms::store::{DATABASE_FILE, HubWriter, InputOutcome, NewTurn, Store};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const HOUR: UnixMillis = 3_600_000;

/// The name of the moderator of a moderated room.
const LEAD: &str = "lead";

/// A wall clock that moves only when the test moves it.
struct ManualClock {
    now: watch::Sender<UnixMillis>,
}

impl ManualClock {
    fn new(now: UnixMillis) -> Arc<Self> {
        Arc::new(Self {
            now: watch::Sender::new(now),
        })
    }

    fn advance(&self, by: UnixMillis) {
        self.now.send_modify(|now| *now += by);
    }
}

impl WallClock for ManualClock {
    fn now(&self) -> UnixMillis {
        *self.now.borrow()
    }

    fn sleep_until(
        &self,
        at: UnixMillis,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let mut now = self.now.subscribe();
        Box::pin(async move {
            let _ = now.wait_for(|now| *now >= at).await;
        })
    }
}

/// The wakes of the hub, in order.
#[derive(Default)]
struct Link {
    wakes: Mutex<Vec<MemberId>>,
}

impl Link {
    fn take_wakes(&self) -> Vec<MemberId> {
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
    clock: Arc<ManualClock>,
    link: Arc<Link>,
    sink: Arc<RecordingSink>,
    hub: HubHandle,
    /// The hub task. The test drops it with the harness.
    _task: JoinHandle<()>,
    room: Room,
}

fn spawn(
    store: &Store,
    clock: &Arc<ManualClock>,
    link: &Arc<Link>,
    sink: &Arc<RecordingSink>,
    writer: HubWriter,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(
        writer,
        store.clone(),
        Arc::clone(link) as Arc<dyn SupervisorLink>,
        Arc::clone(sink) as Arc<dyn EventSink>,
        HubOptions {
            clock: Arc::clone(clock) as Arc<dyn WallClock>,
        },
    )
}

/// Opens the store in `dir` with the clock of the hub.
async fn open_store(dir: &Path, clock: &Arc<ManualClock>) -> Store {
    Store::open_with_clock(
        &dir.join(DATABASE_FILE),
        Arc::clone(clock) as Arc<dyn WallClock>,
    )
    .await
    .unwrap()
}

fn new_agent(name: &str) -> NewAgent {
    NewAgent {
        about: String::new(),
        name: name.into(),
        role: "implementer".into(),
        provider: ProviderId::from("fake"),
        model: None,
        effort: None,
        prompt: String::new(),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
    }
}

impl Harness {
    /// A running room with these agents and the moderator `lead`. Each
    /// member is `idle`.
    async fn moderated(agents: &[&str], settings: RoomSettings) -> Self {
        Self::start(agents, true, settings).await
    }

    /// A running room with these agents and no moderator (a room of an
    /// earlier version: rule 7).
    async fn unmoderated(agents: &[&str], settings: RoomSettings) -> Self {
        Self::start(agents, false, settings).await
    }

    async fn start(agents: &[&str], moderated: bool, settings: RoomSettings) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        let spec = NewRoom {
            full_auto: false,
            name: "gate".into(),
            brief: String::new(),
            repo_path: dir.path().to_string_lossy().into_owned(),
            base_branch: None,
            settings,
            agents: agents.iter().map(|name| new_agent(name)).collect(),
            moderator: moderated.then(|| NewModerator {
                name: LEAD.into(),
                settings: ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from("fake"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        };
        // A room with no moderator has the rows of an earlier version.
        let room_id = if moderated {
            None
        } else {
            let now = clock.now();
            Some(
                common::earlier::earlier_room(&mut writer, spec.clone(), now)
                    .await
                    .id,
            )
        };
        writer.recover().await.unwrap();
        let (hub, task) = spawn(&store, &clock, &link, &sink, writer);
        let room_id = match room_id {
            Some(id) => id,
            None => hub.create_room(spec).await.unwrap().room.id,
        };
        let room = store.room(&room_id).await.unwrap().unwrap();
        let h = Self {
            dir,
            store,
            clock,
            link,
            sink,
            hub,
            _task: task,
            room,
        };
        for member in h.store.members(&h.room.id).await.unwrap() {
            if member.kind == ai_chatrooms::model::MemberKind::Agent {
                h.hub
                    .set_member_status(member.id, MemberStatus::new(MemberState::Idle))
                    .await
                    .unwrap();
            }
        }
        h.link.take_wakes();
        h.sink.take();
        h
    }

    async fn member(&self, name: &str) -> Member {
        self.store
            .members(&self.room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
    }

    async fn id(&self, name: &str) -> MemberId {
        self.member(name).await.id
    }

    async fn status(&self, name: &str, state: MemberState) {
        let id = self.id(name).await;
        self.hub
            .set_member_status(id, MemberStatus::new(state))
            .await
            .unwrap();
    }

    async fn post_as(
        &self,
        origin: PostOrigin,
        draft: MessageDraft,
    ) -> Result<PostReceipt, HubError> {
        self.hub.post(origin, draft).await
    }

    async fn human_post(&self, to: &[&str], body: &str) -> Result<PostReceipt, HubError> {
        let origin = PostOrigin::Human {
            room: self.room.id.clone(),
        };
        self.post_as(origin, draft(to, body)).await
    }

    async fn agent_post(
        &self,
        from: &str,
        to: &[&str],
        body: &str,
    ) -> Result<PostReceipt, HubError> {
        self.agent_draft(from, draft(to, body)).await
    }

    async fn agent_draft(&self, from: &str, draft: MessageDraft) -> Result<PostReceipt, HubError> {
        let origin = PostOrigin::Member(self.id(from).await);
        self.post_as(origin, draft).await
    }

    async fn claim(&self, name: &str, input: &str) -> Claim {
        let id = self.id(name).await;
        self.hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
    }

    async fn finish(&self, name: &str, input: &str) {
        let id = self.id(name).await;
        self.hub
            .finish_inputs(
                id,
                vec![InputId::from(input)],
                Some(TurnId::from(format!("turn-{input}"))),
                InputOutcome::Done,
            )
            .await
            .unwrap();
    }

    async fn message(&self, seq: Seq) -> ai_chatrooms::model::Message {
        self.store
            .messages(&self.room.id, Some(seq - 1), 1, None)
            .await
            .unwrap()
            .remove(0)
    }

    async fn deliveries(&self, seq: Seq) -> Vec<Delivery> {
        self.store.deliveries(&self.room.id, seq).await.unwrap()
    }

    async fn last_seq(&self) -> Seq {
        self.store
            .room(&self.room.id)
            .await
            .unwrap()
            .unwrap()
            .next_seq
            - 1
    }

    async fn room_events(&self) -> Vec<RoomEventKind> {
        self.store
            .room_events(&self.room.id, None, 1_000)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// Writes `count` counted turn rows of the member at the time of now,
    /// as the supervisor does at each `TurnStarted`, in a session of its
    /// own. `first` is the number of the first row: each row has its own
    /// turn ID.
    async fn write_turn_starts(&self, name: &str, first: usize, count: usize) {
        let member = self.id(name).await;
        let supervisor = self.store.supervisor();
        let session = supervisor
            .open_session(
                &member,
                &SessionId::from(format!("session-{name}-{first}")),
                SessionOrigin::Started,
                ai_chatrooms::model::Route::Subscription,
                0,
            )
            .await
            .unwrap();
        for index in first..first + count {
            supervisor
                .begin_turn(&NewTurn {
                    id: TurnId::from(format!("rate-{name}-{index}")),
                    member: member.clone(),
                    session: session.clone(),
                    trigger: TurnTrigger::Delivery,
                    input: String::new(),
                })
                .await
                .unwrap();
        }
        // The next call opens its own session.
        supervisor.end_session(&session).await.unwrap();
    }

    /// The `waiting` and `needs_routing` counts of the last `RoomChanged`
    /// event since the last take.
    fn last_counts(&self) -> Option<(u32, u32)> {
        self.sink
            .take()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::RoomChanged(summary) => Some((summary.waiting, summary.needs_routing)),
                _ => None,
            })
            .next_back()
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

/// The checks of one gate item: the state `needs_routing`, and exactly one
/// delivery, the gate delivery to the moderator.
async fn assert_gate_item(h: &Harness, seq: Seq) {
    assert_eq!(
        h.message(seq).await.routing_state,
        RoutingState::NeedsRouting
    );
    let deliveries = h.deliveries(seq).await;
    assert_eq!(deliveries.len(), 1, "{deliveries:?}");
    let gate = &deliveries[0];
    assert_eq!(gate.recipient, h.id(LEAD).await);
    assert!(gate.needs_routing, "the gate delivery");
    assert_eq!(gate.state, DeliveryState::Pending);
    assert!(!gate.reflagged);
    assert_eq!(gate.attempts, 0);
}

/// One plain delivery to each named member, in this order.
async fn assert_plain(h: &Harness, seq: Seq, recipients: &[&str]) {
    let deliveries = h.deliveries(seq).await;
    let mut wanted = Vec::new();
    for name in recipients {
        wanted.push(h.id(name).await);
    }
    let mut got: Vec<MemberId> = deliveries.iter().map(|d| d.recipient.clone()).collect();
    got.sort();
    wanted.sort();
    assert_eq!(got, wanted);
    assert!(
        deliveries
            .iter()
            .all(|d| !d.needs_routing && d.routed_by.is_none())
    );
}

// ---------------------------------------------------------------------------
// The rules of section 4.1

#[tokio::test]
async fn rule_1_a_closed_room_refuses_each_post_at_the_gate() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    let before = h.last_seq().await;
    assert!(matches!(
        h.agent_post("a", &["b"], "x").await,
        Err(HubError::RoomClosed)
    ));
    assert!(matches!(
        h.agent_post(LEAD, &["b"], "x").await,
        Err(HubError::RoomClosed)
    ));
    assert!(matches!(
        h.human_post(&["b"], "x").await,
        Err(HubError::RoomClosed)
    ));
    assert_eq!(h.last_seq().await, before);
}

#[tokio::test]
async fn rule_2_an_fyi_and_a_message_of_the_moderator_to_nobody_are_stored_only() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let fyi = MessageDraft {
        kind: Some(MessageKind::Fyi),
        ..draft(&["b"], "for the record")
    };
    let receipt = h.agent_draft("a", fyi).await.unwrap();
    assert_eq!(receipt.waiting, None);
    assert!(receipt.delivered_to.is_empty());
    assert_eq!(
        h.message(receipt.seq).await.routing_state,
        RoutingState::StoredOnly
    );
    assert!(h.deliveries(receipt.seq).await.is_empty());

    let note = h.agent_post(LEAD, &[], "a note").await.unwrap();
    assert_eq!(note.waiting, None);
    assert_eq!(
        h.message(note.seq).await.routing_state,
        RoutingState::StoredOnly
    );
    assert!(h.deliveries(note.seq).await.is_empty());
    assert!(h.link.take_wakes().is_empty());
}

#[tokio::test]
async fn rule_3_the_human_and_the_moderator_deliver_to_agents_with_no_gate() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let receipt = h.human_post(&["a", "human"], "do it").await.unwrap();
    assert_eq!(receipt.waiting, None);
    assert_eq!(receipt.delivered_to, vec!["a".to_owned()]);
    assert_eq!(
        h.message(receipt.seq).await.routing_state,
        RoutingState::Addressed
    );
    assert_plain(&h, receipt.seq, &["a"]).await;

    let receipt = h
        .agent_post(LEAD, &["a", "b"], "both of you")
        .await
        .unwrap();
    assert_eq!(receipt.waiting, None);
    assert_eq!(receipt.delivered_to, vec!["a".to_owned(), "b".to_owned()]);
    assert_plain(&h, receipt.seq, &["a", "b"]).await;

    // `all` from the moderator: each agent but the moderator.
    let receipt = h.agent_post(LEAD, &["all"], "everyone").await.unwrap();
    assert_plain(&h, receipt.seq, &["a", "b"]).await;
    // `all` from the human: each agent, also the moderator.
    let receipt = h.human_post(&["all"], "everyone").await.unwrap();
    assert_plain(&h, receipt.seq, &["a", "b", LEAD]).await;
}

#[tokio::test]
async fn rule_4_a_message_of_the_human_to_nobody_is_a_plain_delivery_to_the_moderator() {
    let h = Harness::moderated(&["a"], RoomSettings::default()).await;
    for to in [&[][..], &["human"]] {
        let receipt = h.human_post(to, &format!("where {to:?}")).await.unwrap();
        assert_eq!(receipt.waiting, None);
        assert_eq!(receipt.delivered_to, vec![LEAD.to_owned()]);
        assert_eq!(
            h.message(receipt.seq).await.routing_state,
            RoutingState::Addressed
        );
        assert_plain(&h, receipt.seq, &[LEAD]).await;
    }
    assert_eq!(h.link.take_wakes(), vec![h.id(LEAD).await; 2]);
}

/// The reject writes nothing: no message, no `seq`, no wake and no event
/// (review of PR #419, P3-6).
#[tokio::test]
async fn rule_4_a_message_of_the_human_to_nobody_with_no_moderator_is_rejected() {
    let h = Harness::unmoderated(&["a"], RoomSettings::default()).await;
    let room = h.store.room(&h.room.id).await.unwrap();
    let messages = h
        .store
        .messages(&h.room.id, None, 1_000, None)
        .await
        .unwrap();
    assert!(matches!(
        h.human_post(&[], "where").await,
        Err(HubError::NoRecipient)
    ));
    assert_eq!(h.store.room(&h.room.id).await.unwrap(), room);
    assert_eq!(
        h.store
            .messages(&h.room.id, None, 1_000, None)
            .await
            .unwrap(),
        messages
    );
    assert!(h.link.take_wakes().is_empty());
    assert!(h.sink.take().is_empty());
}

#[tokio::test]
async fn rule_5_a_message_of_an_agent_to_the_moderator_or_the_human_only_is_not_gated() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let receipt = h.agent_post("a", &[LEAD], "a question").await.unwrap();
    assert_eq!(receipt.waiting, None);
    assert_eq!(receipt.delivered_to, vec![LEAD.to_owned()]);
    assert_eq!(
        h.message(receipt.seq).await.routing_state,
        RoutingState::Addressed
    );
    assert_plain(&h, receipt.seq, &[LEAD]).await;

    let receipt = h.agent_post("a", &["human"], "for you").await.unwrap();
    assert_eq!(receipt.waiting, None);
    assert!(receipt.to_human);
    assert!(receipt.delivered_to.is_empty());
    assert_eq!(
        h.message(receipt.seq).await.routing_state,
        RoutingState::Addressed
    );
    assert!(h.deliveries(receipt.seq).await.is_empty());

    let receipt = h.agent_post("a", &[LEAD, "human"], "both").await.unwrap();
    assert_plain(&h, receipt.seq, &[LEAD]).await;
    assert!(h.last_counts().is_none_or(|(waiting, _)| waiting == 0));
}

#[tokio::test]
async fn rule_6_a_message_of_an_agent_to_another_agent_waits_at_the_gate() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let receipt = h.agent_post("a", &["b"], "please review").await.unwrap();
    assert_eq!(receipt.waiting, Some(WaitReason::Moderator));
    assert!(
        receipt.delivered_to.is_empty(),
        "section 7.1: a waiting message has an empty delivered_to"
    );
    assert!(!receipt.to_human);
    assert_gate_item(&h, receipt.seq).await;
    // The message keeps its named recipient.
    assert_eq!(h.message(receipt.seq).await.to, vec![h.id("b").await]);
    // The hub wakes the moderator and nobody else, and the room shows one
    // waiting message.
    assert_eq!(h.link.take_wakes(), vec![h.id(LEAD).await]);
    assert_eq!(h.last_counts(), Some((1, 0)));
    assert!(matches!(h.claim("b", "b1").await, Claim::Nothing));
    let Claim::Batch(batch) = h.claim(LEAD, "m1").await else {
        panic!("the moderator gets the gate item");
    };
    assert_eq!(batch.items.len(), 1);
    // A reply of the agent to an allowed or a routed message gets no pass.
    let reply = MessageDraft {
        reply_to: Some(receipt.seq),
        ..draft(&["b"], "and one more")
    };
    let reply = h.agent_draft("a", reply).await.unwrap();
    assert_eq!(reply.waiting, Some(WaitReason::Moderator));
    assert_gate_item(&h, reply.seq).await;
}

#[tokio::test]
async fn rule_6_mixed_recipients_and_a_message_to_nobody_are_one_gate_item() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let mixed = h
        .agent_post("a", &["b", LEAD, "human"], "for all three")
        .await
        .unwrap();
    assert_eq!(mixed.waiting, Some(WaitReason::Moderator));
    assert!(mixed.to_human, "the human reads it in the timeline at once");
    assert!(mixed.delivered_to.is_empty());
    assert_gate_item(&h, mixed.seq).await;

    for to in [&[][..], &["a"]] {
        let receipt = h
            .agent_post("a", to, &format!("to nobody {to:?}"))
            .await
            .unwrap();
        assert_eq!(receipt.waiting, Some(WaitReason::Moderator));
        assert_gate_item(&h, receipt.seq).await;
        assert!(h.message(receipt.seq).await.to.is_empty());
    }
    // `all` from an agent is refused.
    assert!(matches!(
        h.agent_post("a", &["all"], "everyone").await,
        Err(HubError::AllNotAllowed)
    ));
}

/// Rule 7 at the hub (review of PR #419, P3-6): the depth cap does not hold
/// a message of rule 7. It starts no turn, so it waits for the human also
/// over the cap.
#[tokio::test]
async fn rule_7_a_message_over_the_depth_cap_is_not_capped() {
    let settings = RoomSettings {
        depth_cap: Some(1),
        ..RoomSettings::default()
    };
    let h = Harness::unmoderated(&["a", "b"], settings).await;
    h.human_post(&["a"], "start").await.unwrap();
    assert!(h.claim("a", "a1").await.is_batch());
    let hop = h.agent_post("a", &["b"], "hop").await.unwrap().seq;
    h.finish("a", "a1").await;
    assert_eq!(h.message(hop).await.depth, 1);
    h.hub
        .decide(
            PostOrigin::Human {
                room: h.room.id.clone(),
            },
            h.room.id.clone(),
            hop,
            DecisionDraft::Allow,
        )
        .await
        .unwrap();
    assert!(h.claim("b", "b1").await.is_batch());
    let deep = h.agent_post("b", &["a"], "who takes this?").await.unwrap();
    assert_eq!(deep.waiting, Some(WaitReason::NoModerator));
    let message = h.message(deep.seq).await;
    assert_eq!(message.depth, 2);
    assert_eq!(message.routing_state, RoutingState::NeedsHuman);
    assert!(h.deliveries(deep.seq).await.is_empty());
}

#[tokio::test]
async fn rule_7_with_no_moderator_a_message_of_an_agent_to_another_agent_needs_the_human() {
    let h = Harness::unmoderated(&["a", "b"], RoomSettings::default()).await;
    for (to, body) in [(&["b"][..], "please review"), (&[], "to nobody")] {
        let receipt = h.agent_post("a", to, body).await.unwrap();
        assert_eq!(receipt.waiting, Some(WaitReason::NoModerator));
        assert!(receipt.delivered_to.is_empty());
        assert_eq!(
            h.message(receipt.seq).await.routing_state,
            RoutingState::NeedsHuman
        );
        assert!(h.deliveries(receipt.seq).await.is_empty());
    }
    assert!(h.link.take_wakes().is_empty());
    assert_eq!(h.last_counts(), Some((0, 2)));
    assert!(matches!(h.claim("b", "b1").await, Claim::Nothing));
    // A message to the human only does not wait.
    let receipt = h.agent_post("a", &["human"], "for you").await.unwrap();
    assert_eq!(receipt.waiting, None);
}

// ---------------------------------------------------------------------------
// The receipt (section 5.1, step 6)

#[tokio::test]
async fn the_receipt_says_moderator_unavailable_from_the_stored_state_of_the_moderator() {
    let settings = RoomSettings {
        waiting_per_agent: Some(50),
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    for (index, state) in [
        MemberState::Error,
        MemberState::Held,
        MemberState::Stopped,
        MemberState::Running,
        MemberState::Idle,
    ]
    .into_iter()
    .enumerate()
    {
        h.status(LEAD, state).await;
        let receipt = h
            .agent_post("a", &["b"], &format!("message {index}"))
            .await
            .unwrap();
        let wanted = if matches!(
            state,
            MemberState::Error | MemberState::Held | MemberState::Stopped
        ) {
            WaitReason::ModeratorUnavailable
        } else {
            WaitReason::Moderator
        };
        assert_eq!(receipt.waiting, Some(wanted), "{state:?}");
        // The message waits at the gate in each case.
        assert_gate_item(&h, receipt.seq).await;
    }
}

// ---------------------------------------------------------------------------
// The guardrails of section 16 (issue 1.1)

#[tokio::test]
async fn a_message_over_the_cap_gets_no_gate_delivery() {
    let settings = RoomSettings {
        depth_cap: Some(1),
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    // The moderator has no input: its message has the depth 1, at the cap.
    let to_a = h.agent_post(LEAD, &["a"], "start").await.unwrap();
    assert_eq!(h.message(to_a.seq).await.depth, 1);
    let Claim::Batch(_) = h.claim("a", "a1").await else {
        panic!("a gets the message of the moderator");
    };
    h.link.take_wakes();
    h.sink.take();
    // Rule 6 at the depth 2: capped before the gate.
    let receipt = h.agent_post("a", &["b"], "over the cap").await.unwrap();
    let message = h.message(receipt.seq).await;
    assert_eq!(message.depth, 2);
    assert_eq!(message.routing_state, RoutingState::Capped);
    assert!(
        h.deliveries(receipt.seq).await.is_empty(),
        "no gate delivery"
    );
    assert_eq!(receipt.waiting, None, "a capped message does not wait");
    assert!(receipt.delivered_to.is_empty());
    assert!(
        h.link.take_wakes().is_empty(),
        "the moderator spends no turn"
    );
    assert!(h.room_events().await.contains(&RoomEventKind::DepthCapped {
        seq: receipt.seq,
        depth: 2,
        cap: 1,
    }));
    assert!(
        h.store
            .waiting_of(&h.room.id, &h.id("a").await)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(h.claim(LEAD, "m1").await, Claim::Nothing));
}

#[tokio::test]
async fn the_agent_turn_limit_does_not_hold_the_moderator() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let limit = RoomSettings::default().turns_per_agent_per_hour.unwrap() as usize;
    h.write_turn_starts(LEAD, 0, limit).await;
    let receipt = h.agent_post("a", &["b"], "please review").await.unwrap();
    assert_gate_item(&h, receipt.seq).await;
    assert!(matches!(h.claim(LEAD, "m1").await, Claim::Batch(_)));
    // The same count holds an agent (the rule of M4).
    h.write_turn_starts("b", 0, limit).await;
    h.human_post(&["b"], "work").await.unwrap();
    assert!(matches!(
        h.claim("b", "b1").await,
        Claim::Held(Hold {
            reason: HoldReason::TurnLimit,
            ..
        })
    ));
}

#[tokio::test]
async fn the_121st_turn_of_the_moderator_in_an_hour_is_held() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let limit = RoomSettings::default().moderator_turns_per_hour.unwrap();
    assert_eq!(limit, 120);
    let start = h.clock.now();
    // 119 counted turns in the last hour: the 120th turn starts.
    h.write_turn_starts(LEAD, 0, limit as usize - 1).await;
    let first = h.agent_post("a", &["b"], "one").await.unwrap();
    assert_gate_item(&h, first.seq).await;
    let Claim::Batch(_) = h.claim(LEAD, "m1").await else {
        panic!("the 120th turn of the moderator starts");
    };
    h.write_turn_starts(LEAD, limit as usize - 1, 1).await;
    h.finish(LEAD, "m1").await;
    // The 121st turn is held until the oldest start is one hour old.
    let second = h.agent_post("a", &["b"], "two").await.unwrap();
    let lead = h.id(LEAD).await;
    assert_eq!(
        h.claim(LEAD, "m2").await,
        Claim::Held(Hold {
            reason: HoldReason::TurnLimit,
            until: Some(start + HOUR),
        })
    );
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::TurnLimitHit {
                member: lead,
                limit,
                until: start + HOUR,
            })
    );
    // The gate item waits: its gate delivery stays `pending`.
    assert_gate_item(&h, second.seq).await;
    // One hour later the oldest starts are out, and the claim takes it.
    h.clock.advance(HOUR);
    assert!(matches!(h.claim(LEAD, "m3").await, Claim::Batch(_)));
}

#[tokio::test]
async fn the_moderator_claims_while_each_slot_is_taken() {
    let settings = RoomSettings {
        concurrent_turns: Some(1),
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    h.human_post(&["a"], "work").await.unwrap();
    let Claim::Batch(_) = h.claim("a", "a1").await else {
        panic!("a takes the only slot");
    };
    let gated = h.agent_post("a", &["b"], "please review").await.unwrap();
    assert_gate_item(&h, gated.seq).await;
    // The only slot is taken, and the moderator still claims.
    let Claim::Batch(batch) = h.claim(LEAD, "m1").await else {
        panic!("the moderator waits for no slot");
    };
    assert_eq!(batch.items.len(), 1);
    // The room runs one turn more than the limit. The slot of a holds b.
    h.human_post(&["b"], "work too").await.unwrap();
    assert_eq!(
        h.claim("b", "b1").await,
        Claim::Held(Hold {
            reason: HoldReason::RoomBusy,
            until: None,
        })
    );
    // The moderator takes no slot: with only its turn running, b claims.
    h.finish("a", "a1").await;
    assert!(matches!(h.claim("b", "b2").await, Claim::Batch(_)));
}

#[tokio::test]
async fn a_duplicate_of_a_waiting_message_is_refused() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let first = h.agent_post("a", &["b"], "please review").await.unwrap();
    assert_gate_item(&h, first.seq).await;
    let error = h
        .agent_post("a", &["b"], "please review")
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::DuplicateSend { .. }), "{error:?}");
    // No second message and no second gate item.
    assert_eq!(h.last_seq().await, first.seq);
    assert_eq!(
        h.store
            .waiting_of(&h.room.id, &h.id("a").await)
            .await
            .unwrap(),
        vec![first.seq]
    );
    let Claim::Batch(batch) = h.claim(LEAD, "m1").await else {
        panic!("the moderator gets one gate item");
    };
    assert_eq!(batch.items.len(), 1);
}

#[tokio::test]
async fn the_sixth_waiting_message_of_an_agent_is_refused() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    let limit = RoomSettings::default().waiting_per_agent.unwrap();
    assert_eq!(limit, 5);
    for index in 0..limit {
        let receipt = h
            .agent_post("a", &["b"], &format!("message {index}"))
            .await
            .unwrap();
        assert_eq!(receipt.waiting, Some(WaitReason::Moderator));
    }
    let before = h.last_seq().await;
    for to in [&["b"][..], &[]] {
        let error = h.agent_post("a", to, "one more").await.unwrap_err();
        assert!(
            matches!(error, HubError::WaitingLimit { limit: 5 }),
            "{error:?}"
        );
    }
    assert_eq!(h.last_seq().await, before, "no message is written");
    // A message that is not gated passes: to the moderator, to the human,
    // an fyi.
    h.agent_post("a", &[LEAD], "a question").await.unwrap();
    h.agent_post("a", &["human"], "for you").await.unwrap();
    let fyi = MessageDraft {
        kind: Some(MessageKind::Fyi),
        ..draft(&["b"], "for the record")
    };
    h.agent_draft("a", fyi).await.unwrap();
    // The limit is for each agent.
    let other = h.agent_post("b", &["a"], "my own").await.unwrap();
    assert_eq!(other.waiting, Some(WaitReason::Moderator));
}

/// Issue #447: with no waiting limit, an agent sends more gated messages
/// than the old limit.
#[tokio::test]
async fn with_no_waiting_limit_an_agent_sends_past_the_old_limit() {
    let settings = RoomSettings {
        waiting_per_agent: None,
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let old = RoomSettings::default().waiting_per_agent.unwrap();
    for index in 0..=old * 2 {
        let receipt = h
            .agent_post("a", &["b"], &format!("message {index}"))
            .await
            .unwrap();
        assert_eq!(receipt.waiting, Some(WaitReason::Moderator));
    }
}

/// Issue #447: with no turn limit of the moderator, its 121st turn in an
/// hour starts.
#[tokio::test]
async fn with_no_moderator_turn_limit_the_121st_turn_starts() {
    let settings = RoomSettings {
        moderator_turns_per_hour: None,
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let old = RoomSettings::default().moderator_turns_per_hour.unwrap() as usize;
    h.write_turn_starts(LEAD, 0, old).await;
    let receipt = h.agent_post("a", &["b"], "one").await.unwrap();
    assert_gate_item(&h, receipt.seq).await;
    assert!(matches!(h.claim(LEAD, "m1").await, Claim::Batch(_)));
    assert!(
        !h.room_events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::TurnLimitHit { .. }))
    );
}

#[tokio::test]
async fn the_waiting_limit_also_holds_a_message_for_the_human() {
    let settings = RoomSettings {
        waiting_per_agent: Some(2),
        ..RoomSettings::default()
    };
    let h = Harness::unmoderated(&["a", "b"], settings).await;
    for body in ["one", "two"] {
        let receipt = h.agent_post("a", &["b"], body).await.unwrap();
        assert_eq!(receipt.waiting, Some(WaitReason::NoModerator));
    }
    assert!(matches!(
        h.agent_post("a", &["b"], "three").await,
        Err(HubError::WaitingLimit { limit: 2 })
    ));
}

#[tokio::test]
async fn an_urgent_message_of_the_human_is_never_gated() {
    let h = Harness::moderated(&["a", "b"], RoomSettings::default()).await;
    for to in [&["a"][..], &[LEAD], &["a", LEAD]] {
        let urgent = MessageDraft {
            urgent: true,
            ..draft(to, &format!("stop {to:?}"))
        };
        let receipt = h
            .post_as(
                PostOrigin::Human {
                    room: h.room.id.clone(),
                },
                urgent,
            )
            .await
            .unwrap();
        assert_eq!(receipt.waiting, None);
        let message = h.message(receipt.seq).await;
        assert!(message.urgent);
        assert_eq!(message.routing_state, RoutingState::Addressed);
        assert_plain(&h, receipt.seq, to).await;
    }
}

/// The refused resend through the hub, with rows that the test writes: the
/// decision `refuse` of the store is issue 2.1. The pure check is
/// `check_refused_resend_matches_the_body_and_the_recipients` in
/// `src/hub/guardrails.rs`.
#[tokio::test]
async fn a_message_refused_in_the_last_hour_is_rejected_at_the_post() {
    let settings = RoomSettings {
        duplicate_window_secs: 0,
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b", "c"], settings).await;
    let refused = h.agent_post("a", &["b", "c"], "fix it now").await.unwrap();
    let human = h.id("human").await;
    write_refusal(&h, refused.seq, &human, h.clock.now()).await;
    h.clock.advance(HOUR - 1);

    // The same body and the same set of recipients, in another order. The
    // refused post writes no row.
    let before = h.last_seq().await;
    let error = h
        .agent_post("a", &["c", "b"], "fix it now")
        .await
        .unwrap_err();
    assert!(
        matches!(error, HubError::RefusedBefore { seq } if seq == refused.seq),
        "{error:?}"
    );
    assert_eq!(h.last_seq().await, before, "the refused post writes no row");
    // Another body, another set, another sender: each one passes.
    h.agent_post("a", &["b", "c"], "fix it later")
        .await
        .unwrap();
    h.agent_post("a", &["b"], "fix it now").await.unwrap();
    h.agent_post("b", &["c"], "fix it now").await.unwrap();
    assert_eq!(h.last_seq().await, before + 3);
    // A message that is not gated is not checked.
    h.agent_post("a", &[LEAD], "fix it now").await.unwrap();
    // More than one hour after the refusal, the message passes again.
    h.clock.advance(2);
    let again = h.agent_post("a", &["b", "c"], "fix it now").await.unwrap();
    assert_eq!(again.waiting, Some(WaitReason::Moderator));
}

/// Writes a decision `refuse` of `by` for the message, its state
/// `dismissed` and its gate delivery `done`.
async fn write_refusal(h: &Harness, seq: Seq, by: &MemberId, at: UnixMillis) {
    write_decision(h, seq, by, "refuse", at).await;
}

/// Writes a decision row with this action for the message, the state of the
/// action, and its gate delivery `done`, on a second connection to the
/// database of the test. The store writes the M5 decision only with
/// `decide_gate` (issue 2.1), and only `store/hub.rs` writes the hub tables
/// in the code of the app.
async fn write_decision(h: &Harness, seq: Seq, by: &MemberId, action: &str, at: UnixMillis) {
    use sqlx::sqlite::SqliteConnectOptions;
    let options = SqliteConnectOptions::new()
        .filename(h.dir.path().join(DATABASE_FILE))
        .busy_timeout(Duration::from_secs(5));
    let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
    sqlx::query(
        "INSERT INTO routing_decisions (room_id, seq, decided_by, action, decided_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(h.room.id.as_str())
    .bind(seq)
    .bind(by.as_str())
    .bind(action)
    .bind(at)
    .execute(&pool)
    .await
    .unwrap();
    let state = if action == "refuse" {
        "dismissed"
    } else {
        "routed"
    };
    sqlx::query("UPDATE messages SET routing_state = ? WHERE room_id = ? AND seq = ?")
        .bind(state)
        .bind(h.room.id.as_str())
        .bind(seq)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE deliveries SET state = 'done' WHERE room_id = ? AND seq = ?")
        .bind(h.room.id.as_str())
        .bind(seq)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

/// `Store::refused_of` gives the messages of the sender with a decision
/// `refuse` at or after `since`, in seq order, with the rows that the test
/// writes. An older refusal, another action and another sender are not in
/// it.
#[tokio::test]
async fn refused_of_gives_the_refusals_of_a_sender_since_a_time() {
    let settings = RoomSettings {
        duplicate_window_secs: 0,
        waiting_per_agent: Some(50),
        ..RoomSettings::default()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let (a, b, human) = (h.id("a").await, h.id("b").await, h.id("human").await);
    let since = h.clock.now();
    let mut wanted = Vec::new();
    for (index, (from, action, at, refused)) in [
        ("a", "refuse", since - 1, false),
        ("a", "refuse", since, true),
        ("a", "allow", since + 5, false),
        ("a", "redirect", since + 5, false),
        ("a", "dismiss", since + 5, false),
        ("b", "refuse", since + 5, false),
        ("a", "refuse", since + 9, true),
    ]
    .into_iter()
    .enumerate()
    {
        let to = if from == "a" { "b" } else { "a" };
        let receipt = h
            .agent_post(from, &[to], &format!("message {index}"))
            .await
            .unwrap();
        write_decision(&h, receipt.seq, &human, action, at).await;
        if refused {
            wanted.push(receipt.seq);
        }
    }
    let rows = h.store.refused_of(&h.room.id, &a, since).await.unwrap();
    assert_eq!(rows.iter().map(|m| m.seq).collect::<Vec<_>>(), wanted);
    assert!(rows.iter().all(|m| m.from == a && m.to == vec![b.clone()]));
    assert!(
        h.store
            .refused_of(&h.room.id, &a, since + 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        h.store.refused_of(&h.room.id, &b, 0).await.unwrap().len(),
        1
    );
    // A refused message does not wait.
    assert!(h.store.waiting_of(&h.room.id, &a).await.unwrap().is_empty());
    // Issue 2.1: the read uses the index of the refusals and has no other
    // bound. A message sent long before the window is read when its refusal
    // is in the window.
    let old = h.agent_post("a", &["b"], "an old one").await.unwrap();
    h.clock.advance(26 * HOUR);
    write_refusal(&h, old.seq, &human, h.clock.now()).await;
    let since = h.clock.now() - HOUR;
    let rows = h.store.refused_of(&h.room.id, &a, since).await.unwrap();
    assert_eq!(rows.iter().map(|m| m.seq).collect::<Vec<_>>(), [old.seq]);
}
