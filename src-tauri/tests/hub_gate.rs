//! The gate, part 2, through the real hub with the gate switch on
//! (`docs/design-m5.md`, sections 4.3, 5.2 to 5.6, 8.2, 16 and 17; issue
//! 2.1): the gate decision, the decision notice, the finish, the time limit,
//! Continue and the claim of the moderator.
//!
//! Each test runs the real hub task on a temporary database with
//! `HubOptions.gate: true`, a store with the switch on, a manual wall clock
//! that the hub and the store share, a recording `SupervisorLink` and a
//! recording event sink. The test plays the supervisor: it claims and
//! finishes inputs through the public API. No test needs a CLI, and no rule
//! of the gate reads the supervisor or a driver.
//!
//! A test that needs a stored fact that no command of this issue writes (the
//! two `replace_count` values of a replaced session, a fault in a write) sets
//! it on a second connection to the database of the test.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::clock::{SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, HubOptions, ItemRouting, PostOrigin, SupervisorLink, spawn_hub_with,
};
use ai_chatrooms::model::{
    DecisionAction, DecisionDraft, Delivery, DeliveryState, InputId, Member, MemberId, MemberKind,
    MemberState, MemberStatus, Message, MessageDraft, MessageKind, ModeratorSettings, NewAgent,
    NewModerator, NewRoom, PermissionPreset, PostReceipt, ProviderId, Room, RoomAction,
    RoomEventKind, RoomSettings, RoutingDecision, RoutingState, Seq, SessionId, SessionOrigin,
    TurnId, UnixMillis, WaitReason,
};
use ai_chatrooms::notify::rules::{self as notice_rules, Guardrail, NoticeKind, Rules, Signal};
use ai_chatrooms::store::{DATABASE_FILE, HubWriter, InputOutcome, NewMessage, Store, StoreError};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The name of the moderator.
const LEAD: &str = "lead";

/// The time limit of the gate in the default settings, in milliseconds.
const TIME_LIMIT: UnixMillis = 300_000;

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
    task: JoinHandle<()>,
    room: Room,
}

fn spawn(
    store: &Store,
    clock: &Arc<ManualClock>,
    link: &Arc<Link>,
    sink: &Arc<RecordingSink>,
    writer: HubWriter,
    gate: bool,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(
        writer,
        store.clone(),
        Arc::clone(link) as Arc<dyn SupervisorLink>,
        Arc::clone(sink) as Arc<dyn EventSink>,
        HubOptions {
            clock: Arc::clone(clock) as Arc<dyn WallClock>,
            gate,
        },
    )
}

async fn open_store(dir: &Path, clock: &Arc<ManualClock>) -> Store {
    Store::open_with_clock(
        &dir.join(DATABASE_FILE),
        Arc::clone(clock) as Arc<dyn WallClock>,
    )
    .await
    .unwrap()
    .with_gate(true)
}

fn new_agent(name: &str) -> NewAgent {
    NewAgent {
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

/// Room settings with no duplicate check and a high waiting limit, so that
/// a test can send the same text and many messages.
fn open_settings() -> RoomSettings {
    RoomSettings {
        duplicate_window_secs: 0,
        waiting_per_agent: 50,
        ..RoomSettings::default()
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

fn redirect(to: &[&str], reason: Option<&str>) -> DecisionDraft {
    DecisionDraft::Redirect {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        reason: reason.map(str::to_owned),
    }
}

fn refuse(reason: Option<&str>) -> DecisionDraft {
    DecisionDraft::Refuse {
        reason: reason.map(str::to_owned),
    }
}

impl Harness {
    /// A running room with these agents and the moderator `lead`, the gate
    /// switch on. Each member is `idle`.
    async fn moderated(agents: &[&str], settings: RoomSettings) -> Self {
        Self::start(agents, true, settings).await
    }

    /// A running room with these agents and no moderator (a room of an
    /// earlier version: rule 7), the gate switch on.
    async fn unmoderated(agents: &[&str], settings: RoomSettings) -> Self {
        Self::start(agents, false, settings).await
    }

    async fn start(agents: &[&str], moderated: bool, settings: RoomSettings) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        writer.set_gate(moderated);
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        // A room with no moderator comes from a hub with the switch off.
        let (hub, task) = spawn(&store, &clock, &link, &sink, writer, moderated);
        let spec = NewRoom {
            name: "gate".into(),
            brief: String::new(),
            repo_path: dir.path().to_string_lossy().into_owned(),
            base_branch: None,
            settings,
            agents: agents.iter().map(|name| new_agent(name)).collect(),
            moderator: moderated.then(|| NewModerator {
                name: LEAD.into(),
                settings: ModeratorSettings {
                    provider: ProviderId::from("fake"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        };
        let snapshot = hub.create_room(spec).await.unwrap();
        let room = store.room(&snapshot.room.id).await.unwrap().unwrap();
        let mut h = Self {
            dir,
            store,
            clock,
            link,
            sink,
            hub,
            task,
            room,
        };
        if !moderated {
            h.restart().await;
        }
        for member in h.store.members(&h.room.id).await.unwrap() {
            if member.kind == MemberKind::Agent {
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

    /// A stop and a start of the core with the gate switch on: `recover`,
    /// then a new hub task.
    async fn restart(&mut self) {
        self.restart_with(true).await;
    }

    /// A stop and a start of the core with this value of the gate switch in
    /// the store, the hub writer and the hub: `recover`, then a new hub task.
    async fn restart_with(&mut self, gate: bool) {
        let mut writer = self.stop(gate).await;
        writer.recover().await.unwrap();
        let (hub, task) = spawn(
            &self.store,
            &self.clock,
            &self.link,
            &self.sink,
            writer,
            gate,
        );
        self.hub = hub;
        self.task = task;
    }

    /// Stops the hub task and opens the store again with this value of the
    /// switch. Returns its hub writer, with no `recover` and no hub task.
    async fn stop(&mut self, gate: bool) -> HubWriter {
        self.hub.shutdown().await;
        (&mut self.task).await.unwrap();
        self.store.close().await;
        self.store = open_store(self.dir.path(), &self.clock)
            .await
            .with_gate(gate);
        let mut writer = self.store.take_hub_writer().unwrap();
        writer.set_gate(gate);
        writer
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

    fn human(&self) -> PostOrigin {
        PostOrigin::Human {
            room: self.room.id.clone(),
        }
    }

    async fn as_member(&self, name: &str) -> PostOrigin {
        PostOrigin::Member(self.id(name).await)
    }

    async fn agent_post(
        &self,
        from: &str,
        to: &[&str],
        body: &str,
    ) -> Result<PostReceipt, HubError> {
        let origin = self.as_member(from).await;
        self.hub.post(origin, draft(to, body)).await
    }

    async fn human_post(&self, to: &[&str], body: &str) -> Result<PostReceipt, HubError> {
        self.hub.post(self.human(), draft(to, body)).await
    }

    /// A gate item of `from` for `to`: its seq.
    async fn gated(&self, from: &str, to: &[&str], body: &str) -> Seq {
        let receipt = self.agent_post(from, to, body).await.unwrap();
        assert!(receipt.waiting.is_some(), "{body}: {receipt:?}");
        receipt.seq
    }

    async fn decide(
        &self,
        origin: PostOrigin,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<PostReceipt, HubError> {
        self.hub
            .decide(origin, self.room.id.clone(), seq, decision)
            .await
    }

    async fn lead(&self, seq: Seq, decision: DecisionDraft) -> Result<PostReceipt, HubError> {
        self.decide(self.as_member(LEAD).await, seq, decision).await
    }

    async fn by_human(&self, seq: Seq, decision: DecisionDraft) -> Result<PostReceipt, HubError> {
        self.decide(self.human(), seq, decision).await
    }

    async fn claim(&self, name: &str, input: &str) -> Claim {
        let id = self.id(name).await;
        self.hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
    }

    /// The seq of each item that a claim takes; empty for no batch.
    async fn claim_seqs(&self, name: &str, input: &str) -> Vec<Seq> {
        match self.claim(name, input).await {
            Claim::Batch(batch) => batch.items.iter().map(|item| item.seq).collect(),
            Claim::Nothing | Claim::Held(_) => Vec::new(),
        }
    }

    async fn finish(&self, name: &str, input: &str, outcome: InputOutcome) {
        self.try_finish(name, input, outcome).await.unwrap();
    }

    async fn try_finish(
        &self,
        name: &str,
        input: &str,
        outcome: InputOutcome,
    ) -> Result<(), HubError> {
        let id = self.id(name).await;
        self.hub
            .finish_inputs(
                id,
                vec![InputId::from(input)],
                Some(TurnId::from(format!("turn-{input}"))),
                outcome,
            )
            .await
    }

    async fn message(&self, seq: Seq) -> Message {
        self.store
            .messages(&self.room.id, Some(seq - 1), 1, None)
            .await
            .unwrap()
            .remove(0)
    }

    async fn state(&self, seq: Seq) -> RoutingState {
        self.message(seq).await.routing_state
    }

    async fn deliveries(&self, seq: Seq) -> Vec<Delivery> {
        self.store.deliveries(&self.room.id, seq).await.unwrap()
    }

    async fn delivery_to(&self, seq: Seq, name: &str) -> Option<Delivery> {
        let id = self.id(name).await;
        self.deliveries(seq)
            .await
            .into_iter()
            .find(|delivery| delivery.recipient == id)
    }

    /// The gate delivery of a message.
    async fn gate_row(&self, seq: Seq) -> Delivery {
        let row = self.delivery_to(seq, LEAD).await.unwrap();
        assert!(row.needs_routing, "{row:?}");
        row
    }

    async fn decision(&self, seq: Seq) -> Option<RoutingDecision> {
        self.store
            .decisions(&self.room.id, seq, seq)
            .await
            .unwrap()
            .pop()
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

    async fn escalations(&self) -> Vec<Seq> {
        self.room_events()
            .await
            .into_iter()
            .filter_map(|kind| match kind {
                RoomEventKind::RoutingEscalated { seq } => Some(seq),
                _ => None,
            })
            .collect()
    }

    async fn set_room(&self, action: RoomAction) {
        self.hub
            .set_room_state(self.room.id.clone(), action)
            .await
            .unwrap();
    }

    /// Runs SQL on a second connection to the database of the test.
    async fn sql(&self, statements: &[String]) {
        use sqlx::sqlite::SqliteConnectOptions;
        let options = SqliteConnectOptions::new()
            .filename(self.dir.path().join(DATABASE_FILE))
            .busy_timeout(Duration::from_secs(5));
        let pool = sqlx::SqlitePool::connect_with(options).await.unwrap();
        for statement in statements {
            sqlx::query(sqlx::AssertSqlSafe(statement.clone()))
                .execute(&pool)
                .await
                .unwrap();
        }
        pool.close().await;
    }

    /// The moderator runs a session that was replaced: its open session row
    /// has `replace_count` 0, and its member row 1 (section 10.2).
    async fn replace_the_session_of_the_moderator(&self) {
        let lead = self.id(LEAD).await;
        self.store
            .supervisor()
            .open_session(
                &lead,
                &SessionId::from("old-session"),
                SessionOrigin::Started,
                ai_chatrooms::model::Route::Subscription,
                0,
            )
            .await
            .unwrap();
        self.sql(&[format!(
            "UPDATE members SET replace_count = 1 WHERE id = '{lead}'"
        )])
        .await;
    }

    /// The events since the last take.
    fn events(&self) -> Vec<UiEvent> {
        self.sink.take()
    }

    /// Waits until the hub task ran its timer for the clock of now.
    async fn until<F, Fut>(&self, what: &str, check: F)
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..500 {
            if check().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out: {what}");
    }
}

/// The `MessageAppended` events of these messages, in order.
fn appended(events: &[UiEvent], seq: Seq) -> Vec<RoutingState> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::MessageAppended(view) if view.seq == seq => Some(view.routing_state),
            _ => None,
        })
        .collect()
}

/// The `needs_routing` count (messages that wait for the human) of each
/// `RoomChanged` event.
fn human_counts(events: &[UiEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomChanged(summary) => Some(summary.needs_routing),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The checks of section 5.3, in their order

#[tokio::test]
async fn each_check_of_a_decision_comes_in_its_order() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let first = h.gated("a", &["b"], "first").await;
    let second = h.gated("a", &["b"], "second").await;
    let addressed = h.human_post(&["b"], "work").await.unwrap().seq;

    // 1. The caller is an active member of the room, or the human.
    let stranger = PostOrigin::Member(MemberId::from("stranger"));
    assert!(matches!(
        h.decide(stranger, 99, refuse(None)).await,
        Err(HubError::MemberNotFound(_))
    ));
    // 3. Only the moderator or the human: also for a seq that does not
    // exist (check 4 comes later).
    let a = h.as_member("a").await;
    assert!(matches!(
        h.decide(a.clone(), 99, DecisionDraft::Allow).await,
        Err(HubError::NotModerator)
    ));
    // 4. The message is in the room.
    assert!(matches!(
        h.lead(99, DecisionDraft::Allow).await,
        Err(HubError::UnknownSeq(99))
    ));
    // 6. It waits.
    assert!(matches!(
        h.lead(addressed, DecisionDraft::Allow).await,
        Err(HubError::NotUndecided {
            state: RoutingState::Addressed,
            ..
        })
    ));
    // 6 before 7: a message of `a` that does not wait, while an earlier
    // message of `a` waits, is `NotUndecided`, not `DecideEarlierFirst`.
    let to_human = h.agent_post("a", &["human"], "to you").await.unwrap().seq;
    assert!(matches!(
        h.lead(to_human, DecisionDraft::Allow).await,
        Err(HubError::NotUndecided {
            state: RoutingState::Addressed,
            ..
        })
    ));
    // 7. The order rule: before the reason (check 8) and the targets.
    match h.lead(second, refuse(None)).await {
        Err(HubError::DecideEarlierFirst { seq, earlier }) => {
            assert_eq!((seq, earlier), (second, first));
        }
        other => panic!("{other:?}"),
    }
    // 8. The moderator gives a reason for a redirect and a refusal; a
    // reason has at most 280 characters.
    assert!(matches!(
        h.lead(first, refuse(None)).await,
        Err(HubError::ReasonRequired)
    ));
    assert!(matches!(
        h.lead(first, redirect(&["c"], Some("   "))).await,
        Err(HubError::ReasonRequired)
    ));
    assert!(matches!(
        h.lead(first, refuse(Some(&"r".repeat(281)))).await,
        Err(HubError::NoteTooLong { limit: 280 })
    ));
    // 9. The targets.
    assert!(matches!(
        h.lead(first, redirect(&["nobody"], Some("why"))).await,
        Err(HubError::UnknownMember { .. })
    ));
    assert!(matches!(
        h.lead(first, redirect(&["a", LEAD], Some("why"))).await,
        Err(HubError::NoRouteTarget)
    ));
    // Each refused call wrote nothing.
    assert_eq!(h.state(first).await, RoutingState::NeedsRouting);
    assert_eq!(h.decision(first).await, None);
    assert_eq!(h.last_seq().await, to_human);

    // 5. The first decision wins: also before the order rule.
    h.lead(first, DecisionDraft::Allow).await.unwrap();
    match h.by_human(first, refuse(None)).await {
        Err(HubError::AlreadyDecided { seq, by }) => assert_eq!((seq, by.as_str()), (first, LEAD)),
        other => panic!("{other:?}"),
    }
    // 2. A closed room refuses each decision, before the caller check.
    let c = h.as_member("c").await;
    h.hub.remove_member(h.id("c").await).await.unwrap();
    h.set_room(RoomAction::Close).await;
    assert!(matches!(
        h.decide(a, second, DecisionDraft::Allow).await,
        Err(HubError::InvalidRoomState { .. })
    ));
    // 1 before 2: a removed member in a closed room is `MemberNotFound`.
    assert!(matches!(
        h.decide(c, second, DecisionDraft::Allow).await,
        Err(HubError::MemberNotFound(_))
    ));
}

/// A message of the human is never a gate item, and no decision notice goes
/// to the human (PRD 7.2). Only a row of an earlier version can hold an
/// undecided message of the human (section 13.8): no decision takes it, and
/// the store refuses a decision notice to the human in its transaction.
#[tokio::test]
async fn no_decision_takes_a_waiting_message_of_the_human() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.human_post(&["b"], "work").await.unwrap().seq;
    h.sql(&[format!(
        "UPDATE messages SET routing_state = 'needs_routing' WHERE room_id = '{}' AND seq = {seq}",
        h.room.id
    )])
    .await;
    let last = h.last_seq().await;
    let lead = h.as_member(LEAD).await;
    for (origin, decision) in [
        (lead.clone(), refuse(Some("no"))),
        (lead.clone(), redirect(&["a"], Some("to a"))),
        (lead, DecisionDraft::Allow),
        (h.human(), refuse(None)),
        (h.human(), DecisionDraft::Allow),
    ] {
        let result = h.decide(origin, seq, decision).await;
        assert!(
            matches!(
                result,
                Err(HubError::NotUndecided {
                    seq: of,
                    state: RoutingState::NeedsRouting,
                }) if of == seq
            ),
            "{result:?}"
        );
    }
    assert_eq!(h.decision(seq).await, None);
    assert_eq!(h.last_seq().await, last);
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);

    // The store: a decision notice to the human writes nothing.
    let (human, lead) = (h.id("human").await, h.id(LEAD).await);
    let mut writer = h.stop(true).await;
    let decision = RoutingDecision {
        room_id: h.room.id.clone(),
        seq,
        decided_by: lead.clone(),
        action: DecisionAction::Refuse,
        to: Vec::new(),
        note: Some("no".into()),
        decided_at: h.clock.now(),
        notice_seq: None,
    };
    let notice = NewMessage {
        room_id: h.room.id.clone(),
        from: lead,
        to: vec![human],
        kind: MessageKind::Decision,
        body: "no".into(),
        reply_to: Some(seq),
        depth: 1,
        urgent: false,
        routing_state: RoutingState::Addressed,
        sent_in_turn: None,
    };
    let result = writer
        .decide_gate(&decision, &[], Some(&notice), RoutingState::Dismissed)
        .await;
    assert!(matches!(result, Err(StoreError::Conflict(_))), "{result:?}");
    assert_eq!(h.decision(seq).await, None);
    assert_eq!(h.last_seq().await, last);
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
}

#[tokio::test]
async fn allow_of_a_message_that_names_nobody_is_refused() {
    let h = Harness::moderated(&["a"], open_settings()).await;
    let seq = h.gated("a", &[], "where does this go").await;
    assert!(matches!(
        h.lead(seq, DecisionDraft::Allow).await,
        Err(HubError::NothingToAllow { seq: of }) if of == seq
    ));
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert_eq!(h.decision(seq).await, None);
}

// ---------------------------------------------------------------------------
// Allow, redirect and refuse by the moderator and by the human

#[tokio::test]
async fn the_moderator_allows_a_message_to_the_named_agents() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let seq = h.gated("a", &["b", "human"], "please review").await;
    h.link.take_wakes();
    h.events();
    let receipt = h.lead(seq, DecisionDraft::Allow).await.unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    assert_eq!(receipt.notice_seq, None);
    assert_eq!(receipt.waiting, None);
    assert_eq!(h.state(seq).await, RoutingState::Routed);
    let decision = h.decision(seq).await.unwrap();
    assert_eq!(decision.action, DecisionAction::Allow);
    assert_eq!(decision.decided_by, h.id(LEAD).await);
    assert_eq!(decision.to, vec![h.id("b").await]);
    assert_eq!(decision.notice_seq, None);
    // A plain delivery to b, and the gate delivery is done with no turn.
    let to_b = h.delivery_to(seq, "b").await.unwrap();
    assert_eq!(to_b.state, DeliveryState::Pending);
    assert!(!to_b.needs_routing && to_b.routed_by.is_none());
    let gate = h.gate_row(seq).await;
    assert_eq!((gate.state, gate.turn_id), (DeliveryState::Done, None));
    assert!(h.delivery_to(seq, "c").await.is_none());
    // No decision notice: allow writes no message.
    assert_eq!(h.last_seq().await, seq);
    assert_eq!(h.link.take_wakes(), vec![h.id("b").await]);
    let events = h.events();
    assert_eq!(appended(&events, seq), vec![RoutingState::Routed]);
    // The waiting count of the room went back to 0.
    assert!(
        events
            .iter()
            .any(|event| matches!(event, UiEvent::RoomChanged(summary) if summary.waiting == 0))
    );
    // The deadline is gone: the time limit does not touch a decided message.
    h.clock.advance(2 * TIME_LIMIT);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.state(seq).await, RoutingState::Routed);
    assert!(h.escalations().await.is_empty());
}

#[tokio::test]
async fn the_moderator_redirects_and_the_sender_gets_the_reason_first() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let seq = h.gated("a", &["b"], "please review").await;
    h.link.take_wakes();
    let receipt = h
        .lead(seq, redirect(&["c", "human"], Some("c owns billing")))
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, vec!["c".to_owned()]);
    assert!(receipt.to_human);
    let notice_seq = receipt.notice_seq.unwrap();
    assert_eq!(notice_seq, seq + 1);
    assert_eq!(h.state(seq).await, RoutingState::Routed);
    let decision = h.decision(seq).await.unwrap();
    assert_eq!(decision.action, DecisionAction::Redirect);
    assert_eq!(decision.note.as_deref(), Some("c owns billing"));
    assert_eq!(decision.notice_seq, Some(notice_seq));
    assert_eq!(decision.to, vec![h.id("c").await, h.id("human").await]);
    // The decision notice: from the decider to the sender, one deeper.
    let notice = h.message(notice_seq).await;
    assert_eq!(notice.kind, MessageKind::Decision);
    assert_eq!(notice.from, h.id(LEAD).await);
    assert_eq!(notice.to, vec![h.id("a").await]);
    assert_eq!(notice.reply_to, Some(seq));
    assert_eq!(notice.depth, h.message(seq).await.depth + 1);
    assert_eq!(notice.routing_state, RoutingState::Addressed);
    assert_eq!(
        notice.body,
        format!(
            "Your message #{seq} to \"b\" went to \"c\", \"human\" and not to \"b\". Reason: c owns billing"
        )
    );
    let to_a = h.delivery_to(notice_seq, "a").await.unwrap();
    assert_eq!(to_a.state, DeliveryState::Pending);
    // The redirected delivery has the decider and the reason.
    let to_c = h.delivery_to(seq, "c").await.unwrap();
    assert_eq!(to_c.routed_by, Some(h.id(LEAD).await));
    assert_eq!(to_c.route_note.as_deref(), Some("c owns billing"));
    assert!(h.delivery_to(seq, "b").await.is_none());
    // Each message that c sends because of the redirect comes after the
    // decision notice.
    let answer = h.agent_post("c", &["a"], "done").await.unwrap();
    assert!(answer.seq > notice_seq);
    let wakes = h.link.take_wakes();
    assert!(wakes.contains(&h.id("a").await) && wakes.contains(&h.id("c").await));
}

#[tokio::test]
async fn the_moderator_refuses_and_nobody_else_gets_a_turn() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "please review").await;
    h.link.take_wakes();
    let receipt = h.lead(seq, refuse(Some("b is busy"))).await.unwrap();
    assert!(receipt.delivered_to.is_empty());
    let notice_seq = receipt.notice_seq.unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Dismissed);
    let decision = h.decision(seq).await.unwrap();
    assert_eq!(decision.action, DecisionAction::Refuse);
    assert!(decision.to.is_empty());
    assert_eq!(
        h.message(notice_seq).await.body,
        format!("Your message #{seq} to \"b\" was not delivered. Reason: b is busy")
    );
    assert!(h.delivery_to(seq, "b").await.is_none());
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Done);
    assert_eq!(h.link.take_wakes(), vec![h.id("a").await]);
}

#[tokio::test]
async fn each_text_of_the_decision_notice() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let cases: [(&[&str], bool, DecisionDraft, &str); 8] = [
        (
            &["b"],
            false,
            refuse(Some("no")),
            "Your message #{seq} to \"b\" was not delivered. Reason: no",
        ),
        (
            &[],
            false,
            refuse(Some("no")),
            "Your message #{seq} went to no member. Reason: no",
        ),
        (
            &["b"],
            false,
            redirect(&["c"], Some("c knows")),
            "Your message #{seq} to \"b\" went to \"c\" and not to \"b\". Reason: c knows",
        ),
        (
            &[],
            false,
            redirect(&["c", "b"], Some("both")),
            "Your message #{seq} went to \"c\", \"b\". Reason: both",
        ),
        (
            &["b", "c"],
            true,
            refuse(None),
            "The human dismissed your message #{seq} to \"b\", \"c\".",
        ),
        (
            &[],
            true,
            refuse(None),
            "The human dismissed your message #{seq}.",
        ),
        (
            &["b"],
            true,
            redirect(&["c"], None),
            "The human sent your message #{seq} to \"c\" instead of \"b\".",
        ),
        (
            &[],
            true,
            redirect(&["c"], None),
            "The human sent your message #{seq} to \"c\".",
        ),
    ];
    for (index, (to, human, decision, text)) in cases.into_iter().enumerate() {
        let seq = h.gated("a", to, &format!("case {index}")).await;
        let receipt = if human {
            h.by_human(seq, decision).await
        } else {
            h.lead(seq, decision).await
        }
        .unwrap();
        let notice = h.message(receipt.notice_seq.unwrap()).await;
        assert_eq!(
            notice.body,
            text.replace("{seq}", &seq.to_string()),
            "case {index}"
        );
        let from = if human { "human" } else { LEAD };
        assert_eq!(notice.from, h.id(from).await, "case {index}");
    }
}

#[tokio::test]
async fn the_human_decides_with_a_reason_and_with_none() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    // Deliver, with no reason and no decision notice.
    let one = h.gated("a", &["b"], "one").await;
    let receipt = h.by_human(one, DecisionDraft::Allow).await.unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    let decision = h.decision(one).await.unwrap();
    assert_eq!(decision.decided_by, h.id("human").await);
    assert_eq!(decision.notice_seq, None);
    // A redirect with a reason uses the texts of the moderator.
    let two = h.gated("a", &["b"], "two").await;
    let receipt = h
        .by_human(two, redirect(&["c"], Some("c is free")))
        .await
        .unwrap();
    let notice = h.message(receipt.notice_seq.unwrap()).await;
    assert_eq!(notice.from, h.id("human").await);
    assert!(
        notice.body.ends_with("Reason: c is free"),
        "{}",
        notice.body
    );
    let to_c = h.delivery_to(two, "c").await.unwrap();
    assert_eq!(to_c.routed_by, Some(h.id("human").await));
    // A refusal with no reason still tells the sender.
    let three = h.gated("a", &["b"], "three").await;
    let receipt = h.by_human(three, refuse(Some(" "))).await.unwrap();
    assert!(
        h.message(receipt.notice_seq.unwrap())
            .await
            .body
            .starts_with("The human dismissed")
    );
    assert_eq!(h.decision(three).await.unwrap().note, None);
}

#[tokio::test]
async fn the_order_rule_holds_for_each_sender_on_its_own() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let a1 = h.gated("a", &["b"], "a one").await;
    let b1 = h.gated("b", &["c"], "b one").await;
    let a2 = h.gated("a", &["c"], "a two").await;
    // Another sender is not blocked.
    h.lead(b1, DecisionDraft::Allow).await.unwrap();
    assert!(matches!(
        h.by_human(a2, DecisionDraft::Allow).await,
        Err(HubError::DecideEarlierFirst { earlier, .. }) if earlier == a1
    ));
    // A message in `needs_human` also blocks the later ones of its sender.
    h.clock.advance(TIME_LIMIT + 1);
    h.until("a1 goes to the human", || async {
        h.state(a1).await == RoutingState::NeedsHuman
    })
    .await;
    assert!(matches!(
        h.lead(a2, DecisionDraft::Allow).await,
        Err(HubError::DecideEarlierFirst { .. })
    ));
    // The moderator decides a message in `needs_human`, then the next one.
    h.lead(a1, refuse(Some("later"))).await.unwrap();
    h.lead(a2, DecisionDraft::Allow).await.unwrap();
    assert_eq!(h.state(a2).await, RoutingState::Routed);
}

#[tokio::test]
async fn the_moderator_is_a_target_of_the_human_and_not_of_its_own_allow() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    // The moderator allows a message to it and to b: only b gets it, the
    // moderator read it as the gate item.
    let one = h.gated("a", &["b", LEAD], "one").await;
    let receipt = h.lead(one, DecisionDraft::Allow).await.unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    assert_eq!(h.gate_row(one).await.state, DeliveryState::Done);
    // The human delivers the same kind of message: the gate delivery of the
    // moderator becomes a plain `pending` row.
    let two = h.gated("a", &["b", LEAD], "two").await;
    let receipt = h.by_human(two, DecisionDraft::Allow).await.unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned(), LEAD.to_owned()]);
    let row = h.delivery_to(two, LEAD).await.unwrap();
    assert!(!row.needs_routing);
    assert_eq!(row.state, DeliveryState::Pending);
    // A redirect of the human to the moderator, while its gate delivery is
    // in a turn: the row becomes the redirected `pending` row.
    let three = h.gated("a", &["b"], "three").await;
    assert!(h.claim_seqs(LEAD, "m1").await.contains(&three));
    h.by_human(three, redirect(&[LEAD], None)).await.unwrap();
    let row = h.delivery_to(three, LEAD).await.unwrap();
    assert!(!row.needs_routing);
    assert_eq!(row.state, DeliveryState::Pending);
    assert_eq!(row.routed_by, Some(h.id("human").await));
    // The finish of the running turn does not touch it.
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    assert_eq!(
        h.delivery_to(three, LEAD).await.unwrap().state,
        DeliveryState::Pending
    );
}

#[tokio::test]
async fn a_decision_notice_is_one_deeper_and_is_not_capped() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    // A message of depth 1 (the cap): not capped.
    let seq = h.gated("a", &["b"], "x").await;
    assert_eq!(h.message(seq).await.depth, 1);
    let receipt = h.lead(seq, refuse(Some("no"))).await.unwrap();
    let notice = h.message(receipt.notice_seq.unwrap()).await;
    assert_eq!(notice.depth, 2);
    assert_eq!(notice.routing_state, RoutingState::Addressed);
    assert_eq!(
        h.delivery_to(notice.seq, "a").await.unwrap().state,
        DeliveryState::Pending
    );
    assert!(
        !h.room_events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::DepthCapped { .. }))
    );
}

// ---------------------------------------------------------------------------
// Removed members (section 16, "More rules")

#[tokio::test]
async fn allow_delivers_only_to_the_recipients_that_are_active() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let both = h.gated("a", &["b", "c"], "both").await;
    let only_c = h.gated("a", &["c"], "only c").await;
    h.hub.remove_member(h.id("c").await).await.unwrap();
    let receipt = h.lead(both, DecisionDraft::Allow).await.unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    assert!(h.delivery_to(both, "c").await.is_none());
    assert!(matches!(
        h.lead(only_c, DecisionDraft::Allow).await,
        Err(HubError::NothingToAllow { .. })
    ));
}

#[tokio::test]
async fn redirect_refuses_a_removed_member() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.hub.remove_member(h.id("c").await).await.unwrap();
    assert!(matches!(
        h.lead(seq, redirect(&["c"], Some("c knows"))).await,
        Err(HubError::UnknownMember { .. })
    ));
    assert_eq!(h.decision(seq).await, None);
}

#[tokio::test]
async fn a_decision_on_a_message_of_a_removed_sender_writes_the_notice_with_no_delivery() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.hub.remove_member(h.id("a").await).await.unwrap();
    // The message still waits.
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    let receipt = h.lead(seq, refuse(Some("a left"))).await.unwrap();
    let notice_seq = receipt.notice_seq.unwrap();
    assert_eq!(h.message(notice_seq).await.to, vec![h.id("a").await]);
    assert!(h.deliveries(notice_seq).await.is_empty());
    assert_eq!(h.state(seq).await, RoutingState::Dismissed);
}

// ---------------------------------------------------------------------------
// The lines of section 4.3 and the rows of section 5.5

#[tokio::test]
async fn a_message_undecided_in_two_turns_asks_for_the_human() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    assert_eq!(h.claim_seqs(LEAD, "m1").await, vec![seq]);
    h.link.take_wakes();
    h.events();
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    // The first turn with no decision: the re-flag, in the finish, and a
    // wake of the moderator.
    let row = h.gate_row(seq).await;
    assert_eq!(row.state, DeliveryState::Pending);
    assert!(row.reflagged);
    assert_eq!(row.attempts, 0);
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert_eq!(h.link.take_wakes(), vec![h.id(LEAD).await]);
    // The claim takes the re-flagged row with the mark "second time".
    let Claim::Batch(batch) = h.claim(LEAD, "m2").await else {
        panic!("the moderator gets the item again");
    };
    assert!(matches!(
        batch.items[0].routing,
        ItemRouting::Waits { again: true, .. }
    ));
    h.events();
    h.finish(LEAD, "m2", InputOutcome::Done).await;
    // The second turn: the human, in the finish.
    let row = h.gate_row(seq).await;
    assert_eq!(row.state, DeliveryState::Done);
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.escalations().await, vec![seq]);
    let events = h.events();
    assert_eq!(appended(&events, seq), vec![RoutingState::NeedsHuman]);
    assert!(events.iter().any(|event| matches!(
        event,
        UiEvent::RoomEvent(view) if matches!(view.kind, RoomEventKind::RoutingEscalated { seq: of } if of == seq)
    )));
    assert_eq!(human_counts(&events).last(), Some(&1));
    // The moderator and the human can still decide it.
    h.lead(seq, DecisionDraft::Allow).await.unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Routed);
}

#[tokio::test]
async fn a_stopped_turn_of_the_moderator_brings_its_items_again_one_time() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let one = h.gated("a", &["b"], "one").await;
    let two = h.gated("b", &["a"], "two").await;
    assert_eq!(h.claim_seqs(LEAD, "m1").await, vec![one, two]);
    // The moderator decides one item, and the human stops the turn: a stop
    // ends the turn with `Done`.
    h.lead(one, DecisionDraft::Allow).await.unwrap();
    h.link.take_wakes();
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    assert_eq!(h.gate_row(one).await.state, DeliveryState::Done);
    let row = h.gate_row(two).await;
    assert_eq!((row.state, row.reflagged), (DeliveryState::Pending, true));
    assert_eq!(h.link.take_wakes(), vec![h.id(LEAD).await]);
    assert_eq!(h.claim_seqs(LEAD, "m2").await, vec![two]);
}

#[tokio::test]
async fn a_second_stop_sends_the_items_to_the_human() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let one = h.gated("a", &["b"], "one").await;
    let two = h.gated("b", &["a"], "two").await;
    for input in ["m1", "m2"] {
        assert_eq!(h.claim_seqs(LEAD, input).await, vec![one, two]);
        h.finish(LEAD, input, InputOutcome::Done).await;
    }
    for seq in [one, two] {
        assert_eq!(h.gate_row(seq).await.state, DeliveryState::Done);
        assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    }
    assert_eq!(h.escalations().await, vec![one, two]);
    assert!(h.claim_seqs(LEAD, "m3").await.is_empty());
}

#[tokio::test]
async fn a_counted_retry_is_not_a_turn_with_no_decision() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.claim_seqs(LEAD, "m1").await;
    h.finish(
        LEAD,
        "m1",
        InputOutcome::Retry {
            count_attempt: true,
        },
    )
    .await;
    let row = h.gate_row(seq).await;
    assert_eq!(
        (row.state, row.reflagged, row.attempts),
        (DeliveryState::Pending, false, 1)
    );
    // A retry with no attempt keeps both.
    h.claim_seqs(LEAD, "m2").await;
    h.finish(
        LEAD,
        "m2",
        InputOutcome::Retry {
            count_attempt: false,
        },
    )
    .await;
    let row = h.gate_row(seq).await;
    assert_eq!((row.reflagged, row.attempts), (false, 1));
    // The first completed turn re-flags it, and the attempts stay.
    h.claim_seqs(LEAD, "m3").await;
    h.finish(LEAD, "m3", InputOutcome::Done).await;
    let row = h.gate_row(seq).await;
    assert_eq!(
        (row.state, row.reflagged, row.attempts),
        (DeliveryState::Pending, true, 1)
    );
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
}

#[tokio::test]
async fn a_failed_gate_delivery_asks_for_the_human_in_the_same_finish() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    for (index, input) in ["m1", "m2", "m3"].into_iter().enumerate() {
        h.claim_seqs(LEAD, input).await;
        h.events();
        h.finish(
            LEAD,
            input,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await;
        if index < 2 {
            assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
        }
    }
    let row = h.gate_row(seq).await;
    assert_eq!((row.state, row.attempts), (DeliveryState::Failed, 3));
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.escalations().await, vec![seq]);
    // The event of the new state comes after the event of the failure.
    let events = h.events();
    assert_eq!(
        appended(&events, seq).last(),
        Some(&RoutingState::NeedsHuman)
    );
}

#[tokio::test]
async fn recover_fails_a_gate_delivery_at_its_last_attempt_and_asks_for_the_human() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    for input in ["m1", "m2"] {
        h.claim_seqs(LEAD, input).await;
        h.finish(
            LEAD,
            input,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await;
    }
    // The app stops in the third turn.
    h.claim_seqs(LEAD, "m3").await;
    h.restart().await;
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Failed);
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.escalations().await, vec![seq]);
}

#[tokio::test]
async fn recover_returns_a_gate_delivery_to_pending_with_its_mark() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    h.claim_seqs(LEAD, "m2").await;
    h.restart().await;
    let row = h.gate_row(seq).await;
    assert_eq!(
        (row.state, row.reflagged, row.attempts),
        (DeliveryState::Pending, true, 1)
    );
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    // The moderator decides after the start, and nothing is double.
    assert_eq!(h.claim_seqs(LEAD, "m3").await, vec![seq]);
    h.lead(seq, DecisionDraft::Allow).await.unwrap();
    h.finish(LEAD, "m3", InputOutcome::Done).await;
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Done);
    assert_eq!(h.deliveries(seq).await.len(), 2);
}

#[tokio::test]
async fn a_waiting_message_asks_for_the_human_at_the_time_limit() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.clock.advance(TIME_LIMIT - 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    h.events();
    h.clock.advance(1);
    h.until("the time limit", || async {
        h.state(seq).await == RoutingState::NeedsHuman
    })
    .await;
    assert_eq!(h.escalations().await, vec![seq]);
    // The gate delivery stays: the moderator can still decide.
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Pending);
    h.until("the events of the escalation", || async {
        !h.sink.events().is_empty()
    })
    .await;
    assert_eq!(h.claim_seqs(LEAD, "m1").await, vec![seq]);
    h.lead(seq, redirect(&["human"], Some("you decide")))
        .await
        .unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Routed);
}

/// The time limit during the turn that holds the gate item, then two `Done`
/// finishes: the first re-flags the item, the second ends it. The message
/// went to the human one time: one `RoutingEscalated` (the guard of the
/// escalation: a message that is not `needs_routing` does not change).
#[tokio::test]
async fn the_time_limit_during_a_turn_then_two_finishes_give_one_escalation() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    assert_eq!(h.claim_seqs(LEAD, "m1").await, vec![seq]);
    h.clock.advance(TIME_LIMIT);
    h.until("the time limit", || async {
        h.state(seq).await == RoutingState::NeedsHuman
    })
    .await;
    assert_eq!(h.escalations().await, vec![seq]);
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    let row = h.gate_row(seq).await;
    assert_eq!((row.state, row.reflagged), (DeliveryState::Pending, true));
    assert_eq!(h.claim_seqs(LEAD, "m2").await, vec![seq]);
    h.events();
    h.finish(LEAD, "m2", InputOutcome::Done).await;
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Done);
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.escalations().await, vec![seq]);
    assert!(
        !h.events()
            .iter()
            .any(|event| matches!(event, UiEvent::RoomEvent(_))),
        "a second room event"
    );
}

/// A finish that sends two messages to the human emits the two room events
/// that its transaction wrote, with their stored IDs.
#[tokio::test]
async fn a_finish_that_escalates_two_messages_emits_both_room_events() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let one = h.gated("a", &["b"], "one").await;
    let two = h.gated("b", &["a"], "two").await;
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    h.claim_seqs(LEAD, "m2").await;
    h.events();
    h.finish(LEAD, "m2", InputOutcome::Done).await;
    let events = h.events();
    let emitted: Vec<(i64, RoomEventKind)> = events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => Some((view.id, view.kind.clone())),
            _ => None,
        })
        .collect();
    let mut stored: Vec<(i64, RoomEventKind)> = h
        .store
        .room_events(&h.room.id, None, 2)
        .await
        .unwrap()
        .into_iter()
        .map(|event| (event.id, event.kind))
        .collect();
    stored.sort_by_key(|(id, _)| *id);
    assert_eq!(emitted, stored);
    assert_eq!(
        emitted
            .into_iter()
            .map(|(_, kind)| kind)
            .collect::<Vec<_>>(),
        vec![
            RoomEventKind::RoutingEscalated { seq: one },
            RoomEventKind::RoutingEscalated { seq: two },
        ]
    );
    assert_eq!(appended(&events, one), vec![RoutingState::NeedsHuman]);
    assert_eq!(appended(&events, two), vec![RoutingState::NeedsHuman]);
}

#[tokio::test]
async fn reopen_arms_the_deadline_of_each_waiting_message() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let one = h.gated("a", &["b"], "one").await;
    let two = h.gated("b", &["a"], "two").await;
    h.clock.advance(TIME_LIMIT / 2);
    h.set_room(RoomAction::Close).await;
    // The time of a closed room does not count.
    h.clock.advance(10 * TIME_LIMIT);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.state(one).await, RoutingState::NeedsRouting);
    h.set_room(RoomAction::Reopen).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.state(one).await, RoutingState::NeedsRouting);
    h.clock.advance(TIME_LIMIT / 2);
    h.until("both messages go to the human", || async {
        h.state(one).await == RoutingState::NeedsHuman
            && h.state(two).await == RoutingState::NeedsHuman
    })
    .await;
}

#[tokio::test]
async fn continue_of_a_message_to_nobody_restarts_the_time_limit() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let seq = capped(&h, &[]).await;
    h.clock.advance(TIME_LIMIT);
    h.hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    h.clock.advance(TIME_LIMIT - 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    h.clock.advance(1);
    h.until("the time limit after the Continue", || async {
        h.state(seq).await == RoutingState::NeedsHuman
    })
    .await;
}

// ---------------------------------------------------------------------------
// The claim of the moderator (section 5.2)

#[tokio::test]
async fn the_claim_takes_ten_gate_items_and_the_plain_rows_after_them() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    // 11 gate items of 20 KiB each: with the preview bytes (4 KiB each), the
    // first 10 fit the limit of 64 KiB; with the whole bodies only 3 would.
    let mut gated = Vec::new();
    for index in 0..11 {
        let body = format!("{index:02}{}", "x".repeat(20 * 1024));
        gated.push(h.gated("a", &["b"], &body).await);
    }
    let plain = h
        .human_post(&[LEAD], "a question for you")
        .await
        .unwrap()
        .seq;
    let claimed = h.claim_seqs(LEAD, "m1").await;
    let mut wanted = gated[..10].to_vec();
    wanted.push(plain);
    assert_eq!(claimed, wanted);
    let left = h.gate_row(gated[10]).await;
    assert_eq!(left.state, DeliveryState::Pending);
    // The moderator decides the ten in their order; the next claim takes
    // the 11th.
    for seq in &gated[..10] {
        h.lead(*seq, DecisionDraft::Allow).await.unwrap();
    }
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    assert_eq!(h.claim_seqs(LEAD, "m2").await, vec![gated[10]]);
}

#[tokio::test]
async fn the_claim_stops_at_the_byte_limit_of_the_plain_rows() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let gate = h.gated("a", &["b"], &"g".repeat(30 * 1024)).await;
    let big = h
        .human_post(&[LEAD], &"p".repeat(30 * 1024))
        .await
        .unwrap()
        .seq;
    let over = h
        .human_post(&[LEAD], &"q".repeat(31 * 1024))
        .await
        .unwrap()
        .seq;
    // 4 KiB for the gate item, 30 KiB, then 31 KiB passes the limit.
    assert_eq!(h.claim_seqs(LEAD, "m1").await, vec![gate, big]);
    assert_eq!(
        h.delivery_to(over, LEAD).await.unwrap().state,
        DeliveryState::Pending
    );
}

// ---------------------------------------------------------------------------
// A replaced session (section 10.2)

#[tokio::test]
async fn a_replaced_session_claims_nothing() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.replace_the_session_of_the_moderator().await;
    assert!(h.claim_seqs(LEAD, "m1").await.is_empty());
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Pending);
    // A member with equal counts claims.
    h.sql(&[format!(
        "UPDATE sessions SET replace_count = 1 WHERE member_id = '{}'",
        h.id(LEAD).await
    )])
    .await;
    assert_eq!(h.claim_seqs(LEAD, "m2").await, vec![seq]);
}

#[tokio::test]
async fn the_finish_of_a_replaced_session_returns_its_gate_items_as_new() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    let answer = h.human_post(&[LEAD], "hello").await.unwrap().seq;
    // One turn with no decision, and one counted retry: the row has its
    // mark and one attempt.
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    h.claim_seqs(LEAD, "m2").await;
    h.finish(
        LEAD,
        "m2",
        InputOutcome::Retry {
            count_attempt: true,
        },
    )
    .await;
    let row = h.gate_row(seq).await;
    assert_eq!((row.reflagged, row.attempts), (true, 1));
    let plain = h.human_post(&[LEAD], "hello again").await.unwrap().seq;
    assert_eq!(h.claim_seqs(LEAD, "m3").await, vec![seq, plain]);
    h.replace_the_session_of_the_moderator().await;
    // Each outcome returns the gate item as a new row. A plain row follows
    // the M1 rules.
    h.finish(
        LEAD,
        "m3",
        InputOutcome::Retry {
            count_attempt: true,
        },
    )
    .await;
    let row = h.gate_row(seq).await;
    assert_eq!(
        (row.state, row.reflagged, row.attempts, row.input_id),
        (DeliveryState::Pending, false, 0, None)
    );
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    let plain_row = h.delivery_to(plain, LEAD).await.unwrap();
    assert_eq!(
        (plain_row.state, plain_row.attempts),
        (DeliveryState::Pending, 1)
    );
    assert_eq!(
        h.delivery_to(answer, LEAD).await.unwrap().state,
        DeliveryState::Done
    );
    assert!(h.escalations().await.is_empty());
}

#[tokio::test]
async fn the_done_of_a_replaced_session_is_no_turn_with_no_decision() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    h.claim_seqs(LEAD, "m2").await;
    h.replace_the_session_of_the_moderator().await;
    // The second `Done` would send it to the human; the session was
    // replaced, so the row is new.
    h.finish(LEAD, "m2", InputOutcome::Done).await;
    let row = h.gate_row(seq).await;
    assert_eq!((row.state, row.reflagged), (DeliveryState::Pending, false));
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    // A crash in a turn of the replaced session: `recover` returns the row
    // as new, and never fails it.
    h.sql(&[format!(
        "UPDATE deliveries SET state = 'in_turn', input_id = 'm9', attempts = 2, reflagged = 1 \
         WHERE room_id = '{}' AND seq = {seq}",
        h.room.id
    )])
    .await;
    h.restart().await;
    let row = h.gate_row(seq).await;
    assert_eq!(
        (row.state, row.reflagged, row.attempts),
        (DeliveryState::Pending, false, 0)
    );
}

// ---------------------------------------------------------------------------
// The room: quiet, pause, close, delete

#[tokio::test]
async fn a_room_with_a_gate_delivery_is_not_quiet() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let quiet = || async { h.store.room(&h.room.id).await.unwrap().unwrap().quiet };
    let seq = h.gated("a", &["b"], "x").await;
    assert!(!quiet().await);
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    // A re-flagged gate delivery is a `pending` row: still not quiet.
    assert!(h.gate_row(seq).await.reflagged);
    assert!(!quiet().await);
    let pending = h.store.pending_counts(&h.room.id).await.unwrap();
    let lead = h.id(LEAD).await;
    assert_eq!(
        pending.iter().find(|(id, _)| *id == lead).map(|(_, n)| *n),
        Some(1)
    );
    h.lead(seq, refuse(Some("no"))).await.unwrap();
    h.claim_seqs("a", "a1").await;
    h.finish("a", "a1", InputOutcome::Done).await;
    assert!(quiet().await);
}

#[tokio::test]
async fn a_paused_room_holds_the_gate_delivery() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    h.set_room(RoomAction::Pause).await;
    let seq = h.gated("a", &["b"], "x").await;
    assert!(matches!(h.claim(LEAD, "m1").await, Claim::Held(_)));
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Pending);
    h.set_room(RoomAction::Resume).await;
    assert_eq!(h.claim_seqs(LEAD, "m2").await, vec![seq]);
}

#[tokio::test]
async fn the_human_decides_in_a_paused_room() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.set_room(RoomAction::Pause).await;
    h.by_human(seq, DecisionDraft::Allow).await.unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Routed);
    // The delivery is held with the room.
    assert!(matches!(h.claim("b", "b1").await, Claim::Held(_)));
    h.set_room(RoomAction::Resume).await;
    assert_eq!(h.claim_seqs("b", "b2").await, vec![seq]);
}

#[tokio::test]
async fn a_room_with_waiting_messages_can_close_and_keeps_them() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.set_room(RoomAction::Close).await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Pending);
    assert_eq!(h.decision(seq).await, None);
}

#[tokio::test]
async fn a_closed_room_refuses_each_decision_and_keeps_the_waiting_messages() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.set_room(RoomAction::Close).await;
    for decision in [
        DecisionDraft::Allow,
        redirect(&["b"], Some("why")),
        refuse(Some("no")),
    ] {
        assert!(matches!(
            h.lead(seq, decision.clone()).await,
            Err(HubError::InvalidRoomState { .. })
        ));
        assert!(matches!(
            h.by_human(seq, decision).await,
            Err(HubError::InvalidRoomState { .. })
        ));
    }
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert!(matches!(
        h.hub.continue_message(h.room.id.clone(), seq).await,
        Err(HubError::InvalidRoomState { .. })
    ));
}

#[tokio::test]
async fn delete_room_removes_the_decisions_and_the_decision_notices() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    let notice = h
        .lead(seq, refuse(Some("no")))
        .await
        .unwrap()
        .notice_seq
        .unwrap();
    assert_eq!(h.message(notice).await.kind, MessageKind::Decision);
    h.set_room(RoomAction::Close).await;
    h.hub.delete_room(h.room.id.clone()).await.unwrap();
    assert!(h.store.room(&h.room.id).await.unwrap().is_none());
    assert!(
        h.store
            .decisions(&h.room.id, 0, Seq::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        h.store
            .messages(&h.room.id, None, 100, None)
            .await
            .unwrap()
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// The refused resend (section 16)

#[tokio::test]
async fn a_refused_message_sent_again_is_rejected_with_no_gate_item() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    let seq = h.gated("a", &["b", "c"], "fix it now").await;
    h.lead(seq, refuse(Some("not now"))).await.unwrap();
    let before = h.last_seq().await;
    h.link.take_wakes();
    // The same body to the same set of recipients, in another order.
    assert!(matches!(
        h.agent_post("a", &["c", "b"], "fix it now").await,
        Err(HubError::RefusedBefore { seq: of }) if of == seq
    ));
    assert_eq!(h.last_seq().await, before);
    assert!(h.link.take_wakes().is_empty());
    // Another body, or another set, is a new gate item.
    h.gated("a", &["b"], "fix it now").await;
    h.gated("a", &["b", "c"], "fix it later").await;
    // Another sender is not checked.
    h.gated("b", &["a", "c"], "fix it now").await;
    // A redirect is not a refusal.
    let other = h.gated("c", &["a"], "look").await;
    h.lead(other, redirect(&["b"], Some("b knows")))
        .await
        .unwrap();
    h.gated("c", &["a"], "look").await;
    // After the window, the message passes again.
    h.clock.advance(3_600_001);
    h.gated("a", &["c", "b"], "fix it now").await;
}

// ---------------------------------------------------------------------------
// Continue (section 16)

/// A capped message of `a` to `to`: the moderator sends to `a` (depth 1),
/// `a` claims it and sends at depth 2, over the cap of 1.
async fn capped(h: &Harness, to: &[&str]) -> Seq {
    h.agent_post(LEAD, &["a"], "start").await.unwrap();
    assert!(
        !h.claim_seqs("a", &format!("cap-{}", h.last_seq().await))
            .await
            .is_empty()
    );
    let receipt = h.agent_post("a", to, "over the cap").await.unwrap();
    assert_eq!(receipt.waiting, None);
    assert_eq!(h.state(receipt.seq).await, RoutingState::Capped);
    receipt.seq
}

#[tokio::test]
async fn continue_of_a_gated_message_delivers_it_as_a_decision_of_the_human() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let seq = capped(&h, &["b"]).await;
    h.link.take_wakes();
    let receipt = h
        .hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    assert_eq!(receipt.waiting, None);
    let message = h.message(seq).await;
    assert_eq!(
        (message.routing_state, message.depth),
        (RoutingState::Routed, 0)
    );
    let decision = h.decision(seq).await.unwrap();
    assert_eq!(decision.action, DecisionAction::Allow);
    assert_eq!(decision.decided_by, h.id("human").await);
    assert_eq!(decision.notice_seq, None);
    let to_b = h.delivery_to(seq, "b").await.unwrap();
    assert!(!to_b.needs_routing && to_b.state == DeliveryState::Pending);
    assert!(h.delivery_to(seq, LEAD).await.is_none());
    assert_eq!(h.link.take_wakes(), vec![h.id("b").await]);
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::Continued { seq })
    );
}

#[tokio::test]
async fn continue_is_refused_while_an_earlier_message_of_the_sender_waits() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    // A waiting message of `a` at depth 1, then a capped one at depth 2.
    let earlier = h.gated("a", &["b"], "earlier").await;
    let seq = capped(&h, &["b"]).await;
    match h.hub.continue_message(h.room.id.clone(), seq).await {
        Err(HubError::DecideEarlierFirst {
            seq: of,
            earlier: first,
        }) => {
            assert_eq!((of, first), (seq, earlier));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(h.state(seq).await, RoutingState::Capped);
    assert_eq!(h.decision(seq).await, None);
    // A capped message does not wait: a later message of `a` can be decided.
    h.lead(earlier, DecisionDraft::Allow).await.unwrap();
    h.hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Routed);
}

/// Continue of a capped message of a room with no moderator that names an
/// active agent: the gate decision `allow` of the human (rule 7; design 9.1,
/// "As built (issue 2.1)"). A post of rule 7 has no delivery, so the cap
/// does not hold it: the message was capped with the switch off (a room of
/// M4). The order rule applies.
#[tokio::test]
async fn continue_of_a_capped_message_of_rule_7_is_the_allow_of_the_human() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let mut h = Harness::unmoderated(&["a", "b"], settings).await;
    // M4: `b` sends to `a` at depth 1.
    h.restart_with(false).await;
    h.agent_post("b", &["a"], "start").await.unwrap();
    // M5: an earlier message of `a` waits for the human (rule 7).
    h.restart().await;
    let earlier = h.gated("a", &["b"], "earlier").await;
    assert_eq!(h.state(earlier).await, RoutingState::NeedsHuman);
    // M4: `a` takes "start" and sends at depth 2, over the cap of 1.
    h.restart_with(false).await;
    assert!(!h.claim_seqs("a", "cap").await.is_empty());
    let seq = h.agent_post("a", &["b"], "over the cap").await.unwrap().seq;
    assert_eq!(h.state(seq).await, RoutingState::Capped);

    h.restart().await;
    match h.hub.continue_message(h.room.id.clone(), seq).await {
        Err(HubError::DecideEarlierFirst {
            seq: of,
            earlier: first,
        }) => assert_eq!((of, first), (seq, earlier)),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.state(seq).await, RoutingState::Capped);
    h.by_human(earlier, refuse(None)).await.unwrap();
    h.link.take_wakes();
    let receipt = h
        .hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, vec!["b".to_owned()]);
    assert_eq!(receipt.waiting, None);
    let message = h.message(seq).await;
    assert_eq!(
        (message.routing_state, message.depth),
        (RoutingState::Routed, 0)
    );
    let decision = h.decision(seq).await.unwrap();
    assert_eq!(
        (decision.action, decision.decided_by),
        (DecisionAction::Allow, h.id("human").await)
    );
    let to_b = h.delivery_to(seq, "b").await.unwrap();
    assert!(!to_b.needs_routing && to_b.state == DeliveryState::Pending);
    assert_eq!(h.link.take_wakes(), vec![h.id("b").await]);
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::Continued { seq })
    );
}

#[tokio::test]
async fn continue_of_a_message_to_nobody_puts_it_at_the_gate() {
    let settings = RoomSettings {
        depth_cap: 1,
        ..open_settings()
    };
    let h = Harness::moderated(&["a", "b"], settings).await;
    let seq = capped(&h, &[]).await;
    h.link.take_wakes();
    let receipt = h
        .hub
        .continue_message(h.room.id.clone(), seq)
        .await
        .unwrap();
    assert_eq!(receipt.waiting, Some(WaitReason::Moderator));
    assert!(receipt.delivered_to.is_empty());
    let message = h.message(seq).await;
    assert_eq!(
        (message.routing_state, message.depth),
        (RoutingState::NeedsRouting, 0)
    );
    let gate = h.gate_row(seq).await;
    assert_eq!(gate.state, DeliveryState::Pending);
    assert_eq!(h.link.take_wakes(), vec![h.id(LEAD).await]);
    assert_eq!(h.decision(seq).await, None);
}

// ---------------------------------------------------------------------------
// One notification for a room (section 5.5)

/// The guardrail notices that the events of the hub give to the rules of
/// the notifier.
fn gate_notices(rules: &mut Rules, events: &[UiEvent]) -> usize {
    events
        .iter()
        .filter_map(Signal::from_event)
        .filter_map(|signal| notice_rules::decide(rules, &signal))
        .filter(|notice| {
            notice.kind == NoticeKind::Guardrail && notice.guardrail == Some(Guardrail::GateWait)
        })
        .count()
}

#[tokio::test]
async fn one_notification_for_a_room_while_messages_wait_for_the_human() {
    // A room with no moderator: each gated message waits for the human
    // (rule 7). The first one gives the notice; the second gives none.
    let h = Harness::unmoderated(&["a", "b"], open_settings()).await;
    let mut rules = Rules::new();
    rules.set_gate(true);
    rules.seed_needs_human(&h.room.id, 0);
    let one = h.agent_post("a", &["b"], "one").await.unwrap();
    assert_eq!(one.waiting, Some(WaitReason::NoModerator));
    let two = h.agent_post("b", &["a"], "two").await.unwrap();
    let events = h.events();
    let counts = human_counts(&events);
    assert_eq!((counts.first(), counts.last()), (Some(&1), Some(&2)));
    assert_eq!(gate_notices(&mut rules, &events), 1);
    // Back to 0 and up again: one more notice.
    h.by_human(one.seq, refuse(None)).await.unwrap();
    h.by_human(two.seq, DecisionDraft::Allow).await.unwrap();
    h.agent_post("a", &["b"], "three").await.unwrap();
    let events = h.events();
    assert_eq!(human_counts(&events).last(), Some(&1));
    assert_eq!(gate_notices(&mut rules, &events), 1);
}

#[tokio::test]
async fn an_escalation_of_a_finish_and_of_the_time_limit_give_one_notification() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let mut rules = Rules::new();
    rules.set_gate(true);
    rules.seed_needs_human(&h.room.id, 0);
    let one = h.gated("a", &["b"], "one").await;
    for input in ["m1", "m2"] {
        h.claim_seqs(LEAD, input).await;
        h.finish(LEAD, input, InputOutcome::Done).await;
    }
    assert_eq!(h.state(one).await, RoutingState::NeedsHuman);
    let two = h.gated("b", &["a"], "two").await;
    h.clock.advance(TIME_LIMIT);
    h.until("the time limit", || async {
        h.state(two).await == RoutingState::NeedsHuman
    })
    .await;
    h.until("the events of the escalation", || async {
        h.sink
            .events()
            .iter()
            .any(|event| matches!(event, UiEvent::RoomChanged(s) if s.needs_routing == 2))
    })
    .await;
    assert_eq!(gate_notices(&mut rules, &h.events()), 1);
}

// ---------------------------------------------------------------------------
// One transaction: a fault at each write leaves no row (section 8.2)

/// The fault triggers of this file. Each one fails one write while its name
/// is in the table `test_fault`.
fn fault_triggers() -> Vec<String> {
    let trigger = |name: &str, on: &str, when: &str| {
        format!(
            "CREATE TRIGGER test_fault_{name} BEFORE {on} \
             WHEN EXISTS (SELECT 1 FROM test_fault WHERE name = '{name}'){when} \
             BEGIN SELECT RAISE(ABORT, 'test fault: {name}'); END"
        )
    };
    vec![
        "CREATE TABLE test_fault (name TEXT PRIMARY KEY)".to_owned(),
        trigger("decision", "INSERT ON routing_decisions", ""),
        trigger("state", "UPDATE OF routing_state ON messages", ""),
        trigger("notice", "INSERT ON messages", " AND NEW.kind = 'decision'"),
        trigger(
            "notice_delivery",
            "INSERT ON deliveries",
            " AND NEW.routed_by IS NULL",
        ),
        trigger(
            "routed_delivery",
            "INSERT ON deliveries",
            " AND NEW.routed_by IS NOT NULL",
        ),
        trigger(
            "gate_done",
            "UPDATE OF state ON deliveries",
            " AND NEW.state = 'done'",
        ),
        trigger(
            "reflag",
            "UPDATE OF state ON deliveries",
            " AND NEW.reflagged = 1",
        ),
        trigger("next_seq", "UPDATE OF next_seq ON rooms", ""),
        trigger("event", "INSERT ON room_events", ""),
    ]
}

impl Harness {
    async fn fault(&self, name: &str) {
        self.sql(&[format!("INSERT INTO test_fault (name) VALUES ('{name}')")])
            .await;
    }

    async fn no_fault(&self) {
        self.sql(&["DELETE FROM test_fault".to_owned()]).await;
    }

    /// The rows of the room that a write can change, for a compare.
    async fn rows(&self) -> String {
        let messages = self
            .store
            .messages(&self.room.id, None, 1_000, None)
            .await
            .unwrap();
        let mut text = format!("{messages:?}\n");
        for message in &messages {
            text.push_str(&format!("{:?}\n", self.deliveries(message.seq).await));
        }
        text.push_str(&format!(
            "{:?}\n{:?}\n{:?}",
            self.store
                .decisions(&self.room.id, 0, Seq::MAX)
                .await
                .unwrap(),
            self.room_events().await,
            self.store.room(&self.room.id).await.unwrap()
        ));
        text
    }
}

#[tokio::test]
async fn a_fault_at_each_write_of_a_decision_leaves_no_row() {
    let h = Harness::moderated(&["a", "b", "c"], open_settings()).await;
    h.sql(&fault_triggers()).await;
    let seq = h.gated("a", &["b"], "x").await;
    let before = h.rows().await;
    for name in [
        "decision",
        "state",
        "next_seq",
        "notice",
        "notice_delivery",
        "routed_delivery",
        "gate_done",
    ] {
        h.fault(name).await;
        let result = h.lead(seq, redirect(&["c"], Some("c knows"))).await;
        assert!(
            matches!(result, Err(HubError::Store(_))),
            "{name}: {result:?}"
        );
        assert_eq!(h.rows().await, before, "{name}");
        h.no_fault().await;
    }
    h.lead(seq, redirect(&["c"], Some("c knows")))
        .await
        .unwrap();
    assert_eq!(h.state(seq).await, RoutingState::Routed);
}

#[tokio::test]
async fn a_fault_between_the_writes_of_a_finish_leaves_no_row() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    h.sql(&fault_triggers()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.claim_seqs(LEAD, "m1").await;
    // The re-flag fails: the row stays `in_turn`.
    let before = h.rows().await;
    h.fault("reflag").await;
    assert!(h.try_finish(LEAD, "m1", InputOutcome::Done).await.is_err());
    assert_eq!(h.rows().await, before);
    h.no_fault().await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    h.claim_seqs(LEAD, "m2").await;
    // The second finish: a fault at the state of the message, or at its
    // room event, leaves the gate delivery `in_turn` too.
    let before = h.rows().await;
    for name in ["state", "event", "gate_done"] {
        h.fault(name).await;
        assert!(
            h.try_finish(LEAD, "m2", InputOutcome::Done).await.is_err(),
            "{name}"
        );
        assert_eq!(h.rows().await, before, "{name}");
        assert_eq!(h.gate_row(seq).await.state, DeliveryState::InTurn);
        h.no_fault().await;
    }
    h.finish(LEAD, "m2", InputOutcome::Done).await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
}

#[tokio::test]
async fn a_fault_between_the_writes_of_recover_leaves_no_row() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    h.sql(&fault_triggers()).await;
    let seq = h.gated("a", &["b"], "x").await;
    for input in ["m1", "m2"] {
        h.claim_seqs(LEAD, input).await;
        h.finish(
            LEAD,
            input,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await;
    }
    h.claim_seqs(LEAD, "m3").await;
    h.hub.shutdown().await;
    (&mut h.task).await.unwrap();
    let before = h.rows().await;
    for name in ["state", "event", ""] {
        if !name.is_empty() {
            h.fault(name).await;
        }
        // Each start has a new store and its one writer.
        h.store.close().await;
        h.store = open_store(h.dir.path(), &h.clock).await;
        let mut writer = h.store.take_hub_writer().unwrap();
        writer.set_gate(true);
        if name.is_empty() {
            writer.recover().await.unwrap();
        } else {
            assert!(writer.recover().await.is_err(), "{name}");
            assert_eq!(h.rows().await, before, "{name}");
            h.no_fault().await;
        }
    }
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Failed);
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.escalations().await, vec![seq]);
}

#[tokio::test]
async fn a_fault_in_the_write_of_the_time_limit_leaves_no_row() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    h.sql(&fault_triggers()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.fault("event").await;
    h.clock.advance(TIME_LIMIT);
    // The hub tries and fails; the message stays `needs_routing`, with no
    // room event.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert!(h.escalations().await.is_empty());
    // The timer tries again after 30 s.
    h.no_fault().await;
    h.clock.advance(30_000);
    h.until("the escalation after the retry", || async {
        h.state(seq).await == RoutingState::NeedsHuman
    })
    .await;
    assert_eq!(h.escalations().await, vec![seq]);
}

// ---------------------------------------------------------------------------
// The four store rules with the switch off and on (section 8.2)

/// With the switch off, the claim of the moderator is the M1 claim: each
/// whole body counts, and no cap of gate items applies.
#[tokio::test]
async fn the_claim_of_the_moderator_has_its_m1_form_with_the_switch_off() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let mut gated = Vec::new();
    for index in 0..11 {
        let body = format!("{index:02}{}", "x".repeat(20 * 1024));
        gated.push(h.gated("a", &["b"], &body).await);
    }
    h.human_post(&[LEAD], "a question for you").await.unwrap();
    h.restart_with(false).await;
    // 3 bodies of 20 KiB fit the limit of 64 KiB; a 4th does not.
    assert_eq!(h.claim_seqs(LEAD, "m1").await, gated[..3].to_vec());
}

/// With the switch off, `recover` fails a gate delivery at its last attempt
/// by the M1 rule, and its message stays `needs_routing` with no room
/// event: the timer of M2 sends it to the human.
#[tokio::test]
async fn recover_has_its_m4_form_with_the_switch_off() {
    let mut h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    for input in ["m1", "m2"] {
        h.claim_seqs(LEAD, input).await;
        h.finish(
            LEAD,
            input,
            InputOutcome::Retry {
                count_attempt: true,
            },
        )
        .await;
    }
    h.claim_seqs(LEAD, "m3").await;
    h.restart_with(false).await;
    assert_eq!(h.gate_row(seq).await.state, DeliveryState::Failed);
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    assert!(h.escalations().await.is_empty());
}

#[tokio::test]
async fn the_pending_counts_have_their_m4_form_with_the_switch_off() {
    let h = Harness::moderated(&["a", "b"], open_settings()).await;
    let seq = h.gated("a", &["b"], "x").await;
    h.claim_seqs(LEAD, "m1").await;
    h.finish(LEAD, "m1", InputOutcome::Done).await;
    assert!(h.gate_row(seq).await.reflagged);
    let lead = h.id(LEAD).await;
    let count = |store: Store| {
        let lead = lead.clone();
        let room = h.room.id.clone();
        async move {
            store
                .pending_counts(&room)
                .await
                .unwrap()
                .into_iter()
                .find(|(id, _)| *id == lead)
                .map_or(0, |(_, n)| n)
        }
    };
    assert_eq!(count(h.store.clone().with_gate(true)).await, 1);
    assert_eq!(count(h.store.clone().with_gate(false)).await, 0);
    let snapshot = h
        .store
        .clone()
        .with_gate(false)
        .room_snapshot(&h.room.id)
        .await
        .unwrap()
        .unwrap();
    assert!(snapshot.pending.iter().all(|(id, _)| *id != lead));
}
