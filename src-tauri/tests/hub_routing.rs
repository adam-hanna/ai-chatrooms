//! The routing rules of PRD 7.2 and the moderator flow of PRD 7.3 through the
//! real hub (`docs/design-m2.md`, sections 5.3, 5.4, 5.8 and 12; issue #219).
//!
//! Each test runs the real hub task and the real store on a temporary
//! database, with a recording `SupervisorLink`, a recording event sink and a
//! `ManualClock`. The test plays the supervisor: it claims and finishes the
//! deliveries as a member actor with a scripted driver does. No test starts
//! a CLI, and no test waits for the real time.
//!
//! Some states need a write that no hub command of this issue makes (a
//! closed room, a removed member, a message over the depth cap). The test
//! stops the hub, writes the rows with the `HubWriter` of a new `Store` on the
//! same file, and starts a new hub, as a restart of the app does.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ai_chatrooms::clock::{ManualClock, SystemClock, WallClock};
use ai_chatrooms::events::{RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, HubOptions, ItemRouting, PostOrigin, SupervisorLink, TurnBatch,
    spawn_hub_with,
};
use ai_chatrooms::model::{
    DecisionAction, DecisionDraft, Delivery, DeliveryState, Effort, InputId, MemberId, Message,
    MessageDraft, MessageKind, NewAgent, NewRoom, PostReceipt, ProviderId, RoomAction,
    RoomEventKind, RoomId, RoomSettings, RoomState, RoutingDecision, RoutingState, Seq,
};
use ai_chatrooms::store::{DATABASE_FILE, HubWriter, InputOutcome, NewMessage, Store};
use tokio::task::JoinHandle;

/// A call of the hub to the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signal {
    Added(MemberId),
    Wake(MemberId),
    Stop(MemberId, bool),
}

#[derive(Default)]
struct Link {
    signals: Mutex<Vec<Signal>>,
}

impl Link {
    fn take(&self) -> Vec<Signal> {
        std::mem::take(&mut *self.signals.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn take_wakes(&self) -> Vec<MemberId> {
        self.take()
            .into_iter()
            .filter_map(|signal| match signal {
                Signal::Wake(member) => Some(member),
                _ => None,
            })
            .collect()
    }
}

impl SupervisorLink for Link {
    fn member_added(&self, member: MemberId) {
        self.signals.lock().unwrap().push(Signal::Added(member));
    }
    fn wake(&self, member: MemberId) {
        self.signals.lock().unwrap().push(Signal::Wake(member));
    }
    fn stop_member(&self, member: MemberId, end_session: bool) {
        self.signals
            .lock()
            .unwrap()
            .push(Signal::Stop(member, end_session));
    }
}

/// Opens the store at `path` with the clock of the hub.
async fn open_store(path: &Path, clock: &Arc<ManualClock>) -> Store {
    Store::open_with_clock(path, Arc::clone(clock) as Arc<dyn WallClock>)
        .await
        .unwrap()
}

/// The real hub on a temporary database.
struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    link: Arc<Link>,
    sink: Arc<RecordingSink>,
    clock: Arc<ManualClock>,
    hub: HubHandle,
    task: Option<JoinHandle<()>>,
}

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The hub and the store use the same manual clock. After a restart
        // the hub reads each deadline from a row, so the tests of a deadline
        // are exact to the millisecond.
        let clock = Arc::new(ManualClock::new(SystemClock.now()));
        let store = open_store(&dir.path().join(DATABASE_FILE), &clock).await;
        let writer = store.take_hub_writer().unwrap();
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, task) = start(writer, &store, &link, &sink, &clock);
        Self {
            dir,
            store,
            link,
            sink,
            clock,
            hub,
            task: Some(task),
        }
    }

    fn db(&self) -> PathBuf {
        self.dir.path().join(DATABASE_FILE)
    }

    /// Stops the hub, lets `write` change the rows with a writer of a new
    /// store on the same file, and starts a new hub on that store.
    async fn restart_with<F>(&mut self, write: F)
    where
        F: AsyncFnOnce(&mut HubWriter),
    {
        self.hub.shutdown().await;
        self.task.take().unwrap().await.unwrap();
        let store = open_store(&self.db(), &self.clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        write(&mut writer).await;
        let (hub, task) = start(writer, &store, &self.link, &self.sink, &self.clock);
        self.store = store;
        self.hub = hub;
        self.task = Some(task);
    }

    async fn restart(&mut self) {
        self.restart_with(async |_| {}).await;
    }

    /// The spec of a room with these agents. An agent with the name `lead`
    /// is marked as the moderator.
    fn spec(&self, name: &str, agents: &[&str], settings: RoomSettings) -> NewRoom {
        NewRoom {
            full_auto: false,
            name: name.to_owned(),
            brief: String::new(),
            repo_path: repo(self.dir.path()),
            base_branch: None,
            settings,
            agents: agents
                .iter()
                .map(|agent| NewAgent {
                    about: String::new(),
                    name: (*agent).to_owned(),
                    role: format!("the role of {agent}"),
                    provider: ProviderId::from("test-provider"),
                    model: None,
                    effort: Some(Effort::Low),
                    prompt: String::new(),
                    is_moderator: *agent == "lead",
                    worktree: false,
                    permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
            moderator: None,
        }
    }

    /// A room with these agents. The agent `lead` moves to `moderator`
    /// (`NewRoom::upgraded`, `docs/design-m5.md`, section 13.3): its row
    /// comes after the agents.
    async fn room_with(&self, name: &str, agents: &[&str], settings: RoomSettings) -> RoomId {
        let spec = self.spec(name, agents, settings).upgraded();
        let snapshot = self.hub.create_room(spec).await.unwrap();
        self.sink.take();
        self.link.take();
        snapshot.room.id
    }

    /// A room with the moderator `lead` and the agents `impl` and `reviewer`.
    async fn moderated(&self) -> RoomId {
        self.room_with(
            "moderated",
            &["lead", "impl", "reviewer"],
            RoomSettings::default(),
        )
        .await
    }

    async fn plain(&mut self) -> RoomId {
        self.plain_with(RoomSettings::default()).await
    }

    /// A room with no moderator: `impl` and `reviewer`. M5
    /// (`docs/design-m5.md`, section 13.1): only a room of an earlier
    /// version has no moderator. Its rows are those of the M4 hub
    /// (`common::earlier`), written while the hub is stopped.
    async fn plain_with(&mut self, settings: RoomSettings) -> RoomId {
        let spec = self.spec("plain", &["impl", "reviewer"], settings);
        let now = self.clock.now();
        let room = Arc::new(Mutex::new(None));
        let written = Arc::clone(&room);
        self.restart_with(async move |writer| {
            let row = common::earlier::earlier_room(writer, spec, now).await;
            *written.lock().unwrap() = Some(row.id);
        })
        .await;
        self.hub.ready().await.unwrap();
        self.sink.take();
        self.link.take();
        room.lock().unwrap().take().unwrap()
    }

    async fn id(&self, room: &RoomId, name: &str) -> MemberId {
        self.store
            .members(room)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
            .id
    }

    async fn name_of(&self, id: &MemberId) -> String {
        self.store.member(id).await.unwrap().unwrap().name
    }

    async fn human(&self, room: &RoomId, draft: MessageDraft) -> Result<PostReceipt, HubError> {
        self.hub
            .post(PostOrigin::Human { room: room.clone() }, draft)
            .await
    }

    async fn agent(
        &self,
        room: &RoomId,
        from: &str,
        draft: MessageDraft,
    ) -> Result<PostReceipt, HubError> {
        let id = self.id(room, from).await;
        self.hub.post(PostOrigin::Member(id), draft).await
    }

    async fn decide_as(
        &self,
        room: &RoomId,
        who: &str,
        seq: Seq,
        decision: DecisionDraft,
    ) -> Result<PostReceipt, HubError> {
        let origin = if who == "human" {
            PostOrigin::Human { room: room.clone() }
        } else {
            PostOrigin::Member(self.id(room, who).await)
        };
        self.hub.decide(origin, room.clone(), seq, decision).await
    }

    async fn claim(&self, room: &RoomId, name: &str, input: &str) -> Option<TurnBatch> {
        let id = self.id(room, name).await;
        match self
            .hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
        {
            Claim::Batch(batch) => Some(batch),
            Claim::Nothing => None,
            Claim::Held(hold) => panic!("no guardrail holds this claim: {hold:?}"),
        }
    }

    async fn finish(&self, room: &RoomId, name: &str, input: &str) {
        let id = self.id(room, name).await;
        self.hub
            .finish_inputs(id, vec![InputId::from(input)], None, InputOutcome::Done)
            .await
            .unwrap();
    }

    async fn message(&self, room: &RoomId, seq: Seq) -> Message {
        let messages = self
            .store
            .messages(room, Some(seq - 1), 1, None)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1, "message {seq} exists");
        messages.into_iter().next().unwrap()
    }

    async fn state(&self, room: &RoomId, seq: Seq) -> RoutingState {
        self.message(room, seq).await.routing_state
    }

    /// The deliveries of a message as (recipient name, delivery).
    async fn deliveries(&self, room: &RoomId, seq: Seq) -> Vec<(String, Delivery)> {
        let mut named = Vec::new();
        for delivery in self.store.deliveries(room, seq).await.unwrap() {
            named.push((self.name_of(&delivery.recipient).await, delivery));
        }
        named
    }

    async fn delivery_names(&self, room: &RoomId, seq: Seq) -> Vec<String> {
        self.deliveries(room, seq)
            .await
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    async fn decision(&self, room: &RoomId, seq: Seq) -> Option<RoutingDecision> {
        self.store
            .decisions(room, seq, seq)
            .await
            .unwrap()
            .into_iter()
            .next()
    }

    async fn needs_human(&self, room: &RoomId) -> u32 {
        self.store.needs_human_count(room).await.unwrap()
    }

    async fn room_events(&self, room: &RoomId) -> Vec<RoomEventKind> {
        self.store
            .room_events(room, None, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// Sends two commands through the queue of the hub, one after the other.
    /// After this call, each deadline that was due before the call is
    /// handled.
    ///
    /// One command is not sufficient. `biased` orders the polls of one pass
    /// of the `select!` only. The loop can poll the timer while the time is
    /// not due, then wait for the CPU. The test then moves the clock and
    /// sends the command, and the same pass gets the command before the
    /// timer. The loop makes a new timer after each command, and the new
    /// timer reads the clock of now. So the loop handles each due deadline
    /// before it gets the second command.
    async fn settle(&self, room: &RoomId) {
        let _ = self.hub.mark_read(room.clone(), 0).await;
        let _ = self.hub.mark_read(room.clone(), 0).await;
    }

    /// The `MessageAppended` events of one message since the last `take`.
    fn appended(&self, seq: Seq) -> Vec<ai_chatrooms::model::MessageView> {
        self.sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::MessageAppended(view) if view.seq == seq => Some(view),
                _ => None,
            })
            .collect()
    }

    /// The `needsRouting` counts of the `RoomChanged` events since the last
    /// `take`.
    fn room_counts(&self) -> Vec<u32> {
        self.sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                UiEvent::RoomChanged(summary) => Some(summary.needs_routing),
                _ => None,
            })
            .collect()
    }
}

fn start(
    writer: HubWriter,
    store: &Store,
    link: &Arc<Link>,
    sink: &Arc<RecordingSink>,
    clock: &Arc<ManualClock>,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(
        writer,
        store.clone(),
        Arc::clone(link) as Arc<dyn SupervisorLink>,
        Arc::clone(sink) as Arc<dyn ai_chatrooms::events::EventSink>,
        HubOptions {
            clock: Arc::clone(clock) as Arc<dyn WallClock>,
        },
    )
}

fn repo(dir: &Path) -> String {
    dir.to_str().unwrap().to_owned()
}

fn draft(to: &[&str], body: &str) -> MessageDraft {
    MessageDraft {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

fn reply(to: &[&str], body: &str, reply_to: Seq) -> MessageDraft {
    MessageDraft {
        reply_to: Some(reply_to),
        ..draft(to, body)
    }
}

fn route(to: &[&str], note: Option<&str>) -> DecisionDraft {
    DecisionDraft::Redirect {
        to: to.iter().map(|name| (*name).to_owned()).collect(),
        reason: note.map(str::to_owned),
    }
}

fn dismiss(reason: &str) -> DecisionDraft {
    DecisionDraft::Refuse {
        reason: Some(reason.to_owned()),
    }
}

/// The routing timeout of the default settings, in milliseconds.
fn timeout() -> i64 {
    i64::from(RoomSettings::default().routing_timeout_secs) * 1000
}

// ----- PRD 7.2: one test for each rule -----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_1_a_closed_room_refuses_each_post_decision_and_continue() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let undecided = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let id = room.clone();
    h.restart_with(async move |writer| {
        writer
            .set_room_state(&id, RoomState::Closed, None)
            .await
            .unwrap();
    })
    .await;
    for (who, to) in [("human", vec!["impl"]), ("impl", vec!["reviewer"])] {
        let result = if who == "human" {
            h.human(&room, draft(&to, "hi")).await
        } else {
            h.agent(&room, who, draft(&to, "hi")).await
        };
        assert!(matches!(result, Err(HubError::RoomClosed)), "{result:?}");
    }
    for who in ["human", "lead"] {
        let error = h
            .decide_as(&room, who, undecided.seq, dismiss("no"))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                HubError::InvalidRoomState {
                    state: RoomState::Closed
                }
            ),
            "{error:?}"
        );
    }
    assert!(matches!(
        h.hub.continue_message(room.clone(), undecided.seq).await,
        Err(HubError::InvalidRoomState { .. })
    ));
    assert_eq!(
        h.store.room(&room).await.unwrap().unwrap().next_seq,
        2,
        "nothing was written"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_2_an_fyi_and_an_empty_to_of_the_moderator_are_stored_only() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let fyi = MessageDraft {
        kind: Some(MessageKind::Fyi),
        ..draft(&["reviewer"], "status")
    };
    let receipt = h.agent(&room, "impl", fyi).await.unwrap();
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::StoredOnly);
    assert!(h.deliveries(&room, receipt.seq).await.is_empty());

    // The moderator never gets its own message as needs_routing.
    // Two bodies: both drafts have the same recipients after the check
    // (the sender is left out), so one body twice is a duplicate send.
    for (to, body) in [(&[][..], "a note"), (&["lead"][..], "another note")] {
        let receipt = h.agent(&room, "lead", draft(to, body)).await.unwrap();
        assert!(receipt.delivered_to.is_empty());
        assert_eq!(h.state(&room, receipt.seq).await, RoutingState::StoredOnly);
        assert!(h.deliveries(&room, receipt.seq).await.is_empty());
    }
    assert!(h.link.take_wakes().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_3_each_named_agent_but_the_sender_gets_one_delivery() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    // M5 (`docs/design-m5.md`, section 4.1): rule 3 is the rule of the
    // human and the moderator. A message of an agent to another agent waits
    // at the gate (rule 6: `tests/hub_gate_post.rs`).
    let receipt = h
        .agent(
            &room,
            "lead",
            draft(&["lead", "reviewer", "human"], "review"),
        )
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, ["reviewer"]);
    assert!(receipt.to_human);
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::Addressed);
    let deliveries = h.deliveries(&room, receipt.seq).await;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].0, "reviewer");
    assert!(!deliveries[0].1.needs_routing);
    assert_eq!(h.link.take_wakes(), [h.id(&room, "reviewer").await]);

    // An agent can name the moderator: a plain delivery, no gate (rule 5).
    let receipt = h
        .agent(&room, "impl", draft(&["lead"], "a question"))
        .await
        .unwrap();
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::Addressed);
    assert!(!h.deliveries(&room, receipt.seq).await[0].1.needs_routing);
}

/// M5 (`docs/design-m5.md`, section 4.1): a message of an agent with an
/// empty `to` is a gate item of the moderator (rule 6). A message of the
/// human with an empty `to` is a plain delivery to the moderator (rule 4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_4_and_6_an_empty_to_goes_to_the_moderator() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let receipt = h
        .agent(&room, "impl", draft(&[], "who can?"))
        .await
        .unwrap();
    // A gate item is not a delivery of the message.
    assert!(receipt.delivered_to.is_empty());
    assert_eq!(
        h.state(&room, receipt.seq).await,
        RoutingState::NeedsRouting
    );
    let deliveries = h.deliveries(&room, receipt.seq).await;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].0, "lead");
    assert!(deliveries[0].1.needs_routing);
    assert_eq!(deliveries[0].1.state, DeliveryState::Pending);
    assert_eq!(h.link.take_wakes(), [h.id(&room, "lead").await]);
    // A needs_routing message is not a needs_human message.
    assert_eq!(h.needs_human(&room).await, 0);

    // The human with an empty `to`: rule 4, a plain delivery.
    let receipt = h.human(&room, draft(&[], "please plan")).await.unwrap();
    assert_eq!(receipt.delivered_to, ["lead"]);
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::Addressed);
    let deliveries = h.deliveries(&room, receipt.seq).await;
    assert_eq!(deliveries.len(), 1);
    assert!(!deliveries[0].1.needs_routing);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
/// M5: rule 7 (a room of an earlier version) and rule 4 with no moderator.
async fn rule_7_an_empty_to_with_no_moderator_waits_for_the_human() {
    let mut h = Harness::new().await;
    let room = h.plain().await;
    let receipt = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    assert!(receipt.delivered_to.is_empty());
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::NeedsHuman);
    assert!(h.deliveries(&room, receipt.seq).await.is_empty());
    assert_eq!(h.needs_human(&room).await, 1);
    assert_eq!(h.room_counts(), [1], "RoomChanged carries the new count");
    assert!(h.link.take_wakes().is_empty());

    let error = h.human(&room, draft(&[], "hello")).await.unwrap_err();
    assert!(matches!(error, HubError::NoRecipient), "{error:?}");
}

/// The review of PR #232: M1 rule 5 wrote `needs_routing` with no
/// moderator. No new row gets that state from a room with no moderator.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_new_row_gets_needs_routing_in_a_room_with_no_moderator() {
    let mut h = Harness::new().await;
    // M5 (`docs/design-m5.md`, section 5.1): the waiting limit also holds a
    // message of rule 7. This test sends 8 messages of `impl`.
    let settings = RoomSettings {
        waiting_per_agent: Some(50),
        ..RoomSettings::default()
    };
    let room = h.plain_with(settings).await;
    for (from, to) in [
        ("impl", &[][..]),
        ("impl", &["impl"][..]),
        ("reviewer", &["@reviewer"][..]),
    ] {
        for kind in [
            MessageKind::Message,
            MessageKind::Task,
            MessageKind::Question,
            MessageKind::Result,
        ] {
            let body = format!("{from} {kind} {to:?}");
            let receipt = h
                .agent(
                    &room,
                    from,
                    MessageDraft {
                        kind: Some(kind),
                        ..draft(to, &body)
                    },
                )
                .await
                .unwrap();
            assert_eq!(h.state(&room, receipt.seq).await, RoutingState::NeedsHuman);
            assert!(h.deliveries(&room, receipt.seq).await.is_empty());
        }
    }
    let rows = h.store.messages(&room, Some(0), 100, None).await.unwrap();
    assert!(
        rows.iter()
            .all(|message| message.routing_state != RoutingState::NeedsRouting)
    );
    assert!(h.store.undecided().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_from_the_human_and_the_moderator_expands_and_an_agent_is_refused() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let receipt = h.human(&room, draft(&["all"], "start")).await.unwrap();
    // M5: the moderator row comes after the agents.
    assert_eq!(receipt.delivered_to, ["impl", "reviewer", "lead"]);
    let receipt = h
        .agent(&room, "lead", draft(&["@all"], "plan"))
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, ["impl", "reviewer"]);
    assert_eq!(h.state(&room, receipt.seq).await, RoutingState::Addressed);

    let error = h
        .agent(&room, "impl", draft(&["all"], "hi"))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::AllNotAllowed));
    assert_eq!(
        error.to_string(),
        "only the human and the moderator can send to all; name the members"
    );
}

// ----- PRD 7.3: the decisions -----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_delivers_with_routed_by_and_the_first_decision_wins() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.sink.take();
    h.link.take();

    let receipt = h
        .decide_as(
            &room,
            "lead",
            asked.seq,
            route(
                &["reviewer", "impl", "lead"],
                Some("reviewer knows billing"),
            ),
        )
        .await
        .unwrap();
    // The sender and the caller are left out.
    assert_eq!(receipt.delivered_to, ["reviewer"]);
    assert_eq!(receipt.seq, asked.seq);
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::Routed);
    let lead = h.id(&room, "lead").await;
    let reviewer = h.id(&room, "reviewer").await;
    let routed = h
        .deliveries(&room, asked.seq)
        .await
        .into_iter()
        .find(|(name, _)| name == "reviewer")
        .unwrap()
        .1;
    assert_eq!(routed.routed_by, Some(lead.clone()));
    assert_eq!(routed.route_note.as_deref(), Some("reviewer knows billing"));
    assert_eq!(routed.state, DeliveryState::Pending);
    let decision = h.decision(&room, asked.seq).await.unwrap();
    // M5: the gate decision `redirect`.
    assert_eq!(decision.action, DecisionAction::Redirect);
    assert_eq!(decision.decided_by, lead);
    assert_eq!(decision.to, std::slice::from_ref(&reviewer));
    // M5 (`docs/design-m5.md`, section 5.4): the redirect has a decision
    // notice to the sender `impl`, so `impl` gets a wake too.
    let notice = h.message(&room, asked.seq + 1).await;
    assert_eq!(notice.kind, MessageKind::Decision);
    let impl_id = h.id(&room, "impl").await;
    assert_eq!(notice.to, std::slice::from_ref(&impl_id));
    assert_eq!(h.link.take_wakes(), [reviewer, impl_id]);
    let views = h.appended(asked.seq);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].routing_state, RoutingState::Routed);
    assert_eq!(
        views[0].decision.as_ref().unwrap().action,
        DecisionAction::Redirect
    );
    // The message is not a hop: its depth does not change.
    assert_eq!(h.message(&room, asked.seq).await.depth, 1);

    // The first decision wins.
    for (who, decision) in [("lead", dismiss("late")), ("human", route(&["impl"], None))] {
        let error = h
            .decide_as(&room, who, asked.seq, decision)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("message #{} is already decided by \"lead\"", asked.seq)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_moderator_and_the_human_decide_and_a_route_needs_a_target() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    for who in ["impl", "reviewer"] {
        let error = h
            .decide_as(&room, who, asked.seq, route(&["reviewer"], None))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::NotModerator), "{error:?}");
    }
    // M5: the redirect of the moderator has a reason (section 5.3, check
    // 8), so the target checks get one.
    for to in [&[][..], &["impl"][..], &["lead", "impl"][..]] {
        let error = h
            .decide_as(&room, "lead", asked.seq, route(to, Some("why")))
            .await
            .unwrap_err();
        assert!(matches!(error, HubError::NoRouteTarget), "{to:?}");
    }
    let error = h
        .decide_as(&room, "lead", asked.seq, route(&["nobody"], Some("why")))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::UnknownMember { .. }));
    let error = h
        .decide_as(
            &room,
            "lead",
            asked.seq,
            route(&["reviewer"], Some(&"n".repeat(281))),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::NoteTooLong { limit: 280 }));
    let error = h
        .decide_as(&room, "lead", 99, dismiss("x"))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::UnknownSeq(99)));
    // An addressed message needs no routing. M5: a message of an agent to
    // an agent waits at the gate, so the human sends it.
    let addressed = h.human(&room, draft(&["reviewer"], "x")).await.unwrap();
    let error = h
        .decide_as(&room, "lead", addressed.seq, dismiss("x"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            HubError::NotUndecided {
                state: RoutingState::Addressed,
                ..
            }
        ),
        "{error:?}"
    );
    // Nothing was decided.
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    assert!(h.decision(&room, asked.seq).await.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_human_routes_a_needs_human_message_and_the_count_falls() {
    let mut h = Harness::new().await;
    let room = h.plain().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.sink.take();
    let receipt = h
        .decide_as(&room, "human", asked.seq, route(&["reviewer"], None))
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, ["reviewer"]);
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::Routed);
    let delivery = &h.deliveries(&room, asked.seq).await[0].1;
    assert_eq!(delivery.routed_by, Some(h.id(&room, "human").await));
    assert_eq!(h.needs_human(&room).await, 0);
    assert_eq!(h.room_counts(), [0]);
}

/// Design-m2 5.4: the human routes a message to the moderator. The
/// moderator's `needs_routing` delivery becomes the routed delivery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_human_routes_a_needs_routing_message_to_the_moderator() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let receipt = h
        .decide_as(
            &room,
            "human",
            asked.seq,
            route(&["all"], Some("lead, take it")),
        )
        .await
        .unwrap();
    // M5: the moderator row comes after the agents.
    assert_eq!(receipt.delivered_to, ["reviewer", "lead"]);
    let deliveries = h.deliveries(&room, asked.seq).await;
    assert_eq!(deliveries.len(), 2, "the moderator has one row");
    let lead = &deliveries
        .iter()
        .find(|(name, _)| name == "lead")
        .unwrap()
        .1;
    assert!(!lead.needs_routing);
    assert_eq!(lead.routed_by, Some(h.id(&room, "human").await));
    assert_eq!(lead.state, DeliveryState::Pending);
    // The claim keeps the routed delivery.
    let batch = h.claim(&room, "lead", "in-1").await.unwrap();
    assert_eq!(batch.items.len(), 1);
    assert_eq!(batch.items[0].seq, asked.seq);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dismiss_writes_its_decision_and_the_state() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let receipt = h
        .decide_as(&room, "lead", asked.seq, dismiss("answered in #1"))
        .await
        .unwrap();
    assert!(receipt.delivered_to.is_empty());
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::Dismissed);
    let decision = h.decision(&room, asked.seq).await.unwrap();
    // M5: the gate decision `refuse`.
    assert_eq!(decision.action, DecisionAction::Refuse);
    assert_eq!(decision.note.as_deref(), Some("answered in #1"));
    assert!(decision.to.is_empty());
    let error = h
        .decide_as(&room, "human", asked.seq, dismiss(" "))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::AlreadyDecided { .. }));
    // A refusal of the moderator needs a reason (M5: `ReasonRequired`).
    let other = h.agent(&room, "impl", draft(&[], "again?")).await.unwrap();
    let error = h
        .decide_as(&room, "lead", other.seq, dismiss(" \n"))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::ReasonRequired), "{error:?}");
}

/// M5 (`docs/design-m5.md`, section 9.5): the reply decision of M2 is
/// removed. A reply of the moderator or of the human is a plain message and
/// decides nothing: the message waits until a gate decision. The gate
/// decisions have their tests in `tests/hub_gate.rs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_of_the_moderator_or_the_human_decides_nothing() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h
        .agent(&room, "impl", draft(&[], "is it done?"))
        .await
        .unwrap();
    let answer = h
        .agent(&room, "lead", reply(&["impl"], "yes", asked.seq))
        .await
        .unwrap();
    assert_eq!(answer.delivered_to, ["impl"]);
    // The reply itself is a plain message of rule 3.
    assert_eq!(h.state(&room, answer.seq).await, RoutingState::Addressed);
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    assert!(h.decision(&room, asked.seq).await.is_none());

    // The reply of the human to a `needs_human` message of a room of an
    // earlier version: the count does not fall.
    let plain = h.plain().await;
    let asked = h.agent(&plain, "impl", draft(&[], "who?")).await.unwrap();
    assert_eq!(h.needs_human(&plain).await, 1);
    h.human(&plain, reply(&["impl"], "you", asked.seq))
        .await
        .unwrap();
    assert_eq!(h.state(&plain, asked.seq).await, RoutingState::NeedsHuman);
    assert!(h.decision(&plain, asked.seq).await.is_none());
    assert_eq!(h.needs_human(&plain).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decided_needs_routing_delivery_does_not_reach_the_moderator() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.decide_as(&room, "human", asked.seq, dismiss("not needed"))
        .await
        .unwrap();
    assert!(h.claim(&room, "lead", "in-1").await.is_none());
    let lead = &h.deliveries(&room, asked.seq).await[0].1;
    assert_eq!(lead.state, DeliveryState::Done);
    assert_eq!(lead.turn_id, None, "no turn took it");
}

/// M5 (`docs/design-m5.md`, sections 4.3 and 5.5): a turn of the moderator
/// that ends with no gate decision flags the item again, in the transaction
/// of the finish. The re-flagged row is `pending` and counts in the pending
/// count, and the hub wakes the moderator: the next claim takes it with the
/// mark "second time". A second turn with no decision asks for the human.
/// (M2: the re-flag woke nobody and was not counted.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undecided_message_is_flagged_again_one_time() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let batch = h.claim(&room, "lead", "in-1").await.unwrap();
    assert_eq!(batch.items[0].seq, asked.seq);
    h.link.take();
    h.sink.take();
    h.finish(&room, "lead", "in-1").await;
    let lead = &h.deliveries(&room, asked.seq).await[0].1;
    assert_eq!(lead.state, DeliveryState::Pending);
    assert!(lead.reflagged);
    assert!(lead.needs_routing);
    assert_eq!(lead.attempts, 0);
    let lead_id = h.id(&room, "lead").await;
    assert_eq!(
        h.link.take_wakes(),
        std::slice::from_ref(&lead_id),
        "the re-flag wakes the moderator"
    );
    let counts: Vec<u32> = h
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == lead_id => Some(view.pending_deliveries),
            _ => None,
        })
        .collect();
    assert_eq!(counts.last(), Some(&1), "{counts:?}");
    let pending = h.store.pending_counts(&room).await.unwrap();
    assert!(pending.contains(&(lead_id.clone(), 1)), "{pending:?}");
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);

    // The claim after the turn takes it, with the mark "second time".
    let batch = h.claim(&room, "lead", "in-2").await.unwrap();
    let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
    assert_eq!(seqs, [asked.seq]);
    assert!(matches!(
        batch.items[0].routing,
        ItemRouting::Waits { again: true, .. }
    ));
    h.finish(&room, "lead", "in-2").await;
    // One time only: the second turn with no decision asks for the human.
    let lead = &h.deliveries(&room, asked.seq).await[0].1;
    assert_eq!(lead.state, DeliveryState::Done);
    assert!(h.claim(&room, "lead", "in-3").await.is_none());
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsHuman);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_decided_in_the_turn_is_not_flagged_again() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.claim(&room, "lead", "in-1").await.unwrap();
    h.decide_as(&room, "lead", asked.seq, dismiss("done already"))
        .await
        .unwrap();
    h.finish(&room, "lead", "in-1").await;
    let lead = &h.deliveries(&room, asked.seq).await[0].1;
    assert_eq!(lead.state, DeliveryState::Done);
    assert!(!lead.reflagged);
}

// ----- PRD 7.3: the timeout -----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undecided_message_goes_to_the_human_at_the_timeout() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.clock.advance(timeout() - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    h.sink.take();

    h.clock.advance(1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsHuman);
    assert_eq!(
        h.room_events(&room).await,
        [RoomEventKind::RoutingEscalated { seq: asked.seq }]
    );
    assert_eq!(
        h.appended(asked.seq)[0].routing_state,
        RoutingState::NeedsHuman
    );
    assert_eq!(h.room_counts(), [1]);
    // The moderator can still decide it (M5: with a reason).
    h.decide_as(
        &room,
        "lead",
        asked.seq,
        route(&["reviewer"], Some("yours")),
    )
    .await
    .unwrap();
    assert_eq!(h.needs_human(&room).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decided_message_does_not_escalate() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.decide_as(
        &room,
        "lead",
        asked.seq,
        route(&["reviewer"], Some("yours")),
    )
    .await
    .unwrap();
    h.clock.advance(timeout() * 2);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::Routed);
    assert!(h.room_events(&room).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_from_before_a_restart_fires_after_it() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.clock.advance(timeout() / 2);
    h.restart().await;
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    h.clock.advance(timeout() / 2 - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    h.clock.advance(1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsHuman);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_room_gets_no_timeout() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let id = room.clone();
    h.restart_with(async move |writer| {
        writer
            .set_room_state(&id, RoomState::Closed, None)
            .await
            .unwrap();
    })
    .await;
    h.clock.advance(timeout() * 3);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    assert!(h.room_events(&room).await.is_empty());
}

/// The review of PR #234: a crash between the remove of the moderator and
/// the escalation of its messages. At startup they go to the human at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_startup_the_messages_of_a_removed_moderator_go_to_the_human_at_once() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let lead = h.id(&room, "lead").await;
    let at = h.clock.now();
    h.restart_with(async move |writer| {
        writer.remove_member(&lead, at).await.unwrap();
    })
    .await;
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsHuman);
    assert_eq!(
        h.room_events(&room).await,
        [RoomEventKind::RoutingEscalated { seq: asked.seq }]
    );
    // With no moderator, the room uses rule 7 now.
    let next = h.agent(&room, "impl", draft(&[], "anyone?")).await.unwrap();
    assert_eq!(h.state(&room, next.seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.needs_human(&room).await, 2);
}

// ----- The depth cap and Continue (PRD 7.5) -----

/// Appends a message of `from` in the state `capped`, with no delivery, as
/// the post flow does over the depth cap.
async fn seed_capped(h: &mut Harness, room: &RoomId, from: &str, to: &[&str]) -> Seq {
    let from = h.id(room, from).await;
    let mut to_ids = Vec::new();
    for name in to {
        to_ids.push(h.id(room, name).await);
    }
    let room = room.clone();
    let seq = Arc::new(Mutex::new(0));
    let out = Arc::clone(&seq);
    h.restart_with(async move |writer| {
        let message = writer
            .append_message(
                &NewMessage {
                    room_id: room,
                    from,
                    to: to_ids,
                    kind: MessageKind::Message,
                    body: "deep".into(),
                    reply_to: None,
                    depth: 13,
                    urgent: false,
                    routing_state: RoutingState::Capped,
                    sent_in_turn: None,
                },
                &[],
            )
            .await
            .unwrap();
        *out.lock().unwrap() = message.seq;
    })
    .await;
    *seq.lock().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continue_delivers_a_capped_message_at_depth_0_one_time() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let capped = seed_capped(&mut h, &room, "impl", &["reviewer"]).await;
    h.sink.take();
    h.link.take();

    let receipt = h.hub.continue_message(room.clone(), capped).await.unwrap();
    assert_eq!(receipt.delivered_to, ["reviewer"]);
    let message = h.message(&room, capped).await;
    assert_eq!(message.depth, 0);
    // M5 (`docs/design-m5.md`, section 16, "Continue"): Continue of a capped
    // message of an agent for an agent is the gate decision `allow` of the
    // human, so the message is `routed`.
    assert_eq!(message.routing_state, RoutingState::Routed);
    assert_eq!(h.delivery_names(&room, capped).await, ["reviewer"]);
    assert_eq!(h.link.take_wakes(), [h.id(&room, "reviewer").await]);
    assert_eq!(
        h.room_events(&room).await,
        [RoomEventKind::Continued { seq: capped }]
    );
    let error = h
        .hub
        .continue_message(room.clone(), capped)
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::InvalidArguments(_)), "{error:?}");
    assert_eq!(h.delivery_names(&room, capped).await, ["reviewer"]);

    // A capped message with an empty `to` goes to the gate (rule 6) and
    // gets a deadline from the Continue.
    let capped = seed_capped(&mut h, &room, "impl", &[]).await;
    h.hub.continue_message(room.clone(), capped).await.unwrap();
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsRouting);
    h.clock.advance(timeout() - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsRouting);
    assert!(h.deliveries(&room, capped).await[0].1.needs_routing);
    h.clock.advance(1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsHuman);
}

/// Design-m2 5.5: the depth cap does not apply at a decision. A route is
/// not a hop, so a message that is over a lower cap now is delivered; the
/// cap holds the next message of its recipient.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_of_a_deep_message_is_not_capped() {
    let mut h = Harness::new().await;
    let settings = RoomSettings {
        depth_cap: Some(1),
        ..RoomSettings::default()
    };
    let room = h
        .room_with("deep", &["lead", "impl", "reviewer"], settings)
        .await;
    let from = h.id(&room, "impl").await;
    let lead = h.id(&room, "lead").await;
    let id = room.clone();
    h.restart_with(async move |writer| {
        writer
            .append_message(
                &NewMessage {
                    room_id: id,
                    from,
                    to: Vec::new(),
                    kind: MessageKind::Message,
                    body: "deep and undecided".into(),
                    reply_to: None,
                    depth: 5,
                    urgent: false,
                    routing_state: RoutingState::NeedsRouting,
                    sent_in_turn: None,
                },
                &[lead],
            )
            .await
            .unwrap();
    })
    .await;
    let receipt = h
        .decide_as(&room, "lead", 1, route(&["reviewer"], Some("yours")))
        .await
        .unwrap();
    assert_eq!(receipt.delivered_to, ["reviewer"]);
    assert_eq!(h.state(&room, 1).await, RoutingState::Routed);
    assert_eq!(h.message(&room, 1).await.depth, 5);
}

// ----- The close proposal (design-m2 5.8) -----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_proposal_is_one_at_a_time_and_a_decline_clears_it() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let impl_id = h.id(&room, "impl").await;
    let error = h
        .hub
        .propose_close(impl_id, "done".into())
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::NotModerator));
    let error = h.hub.answer_close(room.clone(), false).await.unwrap_err();
    assert!(matches!(error, HubError::InvalidArguments(_)));

    let lead = h.id(&room, "lead").await;
    let receipt = h
        .hub
        .propose_close(lead.clone(), "the work is done".into())
        .await
        .unwrap();
    assert!(receipt.to_human);
    assert!(receipt.delivered_to.is_empty());
    let message = h.message(&room, receipt.seq).await;
    assert_eq!(message.kind, MessageKind::Result);
    assert_eq!(message.from, lead);
    assert_eq!(message.to, [h.id(&room, "human").await]);
    let row = h.store.room(&room).await.unwrap().unwrap();
    assert_eq!(row.close_proposal, Some(receipt.seq));
    assert_eq!(
        h.room_events(&room).await,
        [RoomEventKind::CloseProposed {
            seq: receipt.seq,
            by: lead.clone()
        }]
    );
    let error = h
        .hub
        .propose_close(lead.clone(), "again".into())
        .await
        .unwrap_err();
    assert!(
        matches!(error, HubError::CloseProposalOpen(seq) if seq == receipt.seq),
        "{error:?}"
    );

    let summary = h.hub.answer_close(room.clone(), false).await.unwrap();
    assert_eq!(summary.close_proposal, None);
    assert_eq!(summary.state, RoomState::Running);
    assert_eq!(
        h.store.room(&room).await.unwrap().unwrap().close_proposal,
        None
    );
    assert_eq!(
        h.room_events(&room).await.last(),
        Some(&RoomEventKind::CloseDeclined { seq: receipt.seq })
    );
    // A new proposal is possible now.
    h.hub.propose_close(lead, "now done".into()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_close_proposal_closes_the_room() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let lead = h.id(&room, "lead").await;
    h.hub.propose_close(lead, "done".into()).await.unwrap();
    let summary = h.hub.answer_close(room.clone(), true).await.unwrap();
    assert_eq!(summary.state, RoomState::Closed);
    assert_eq!(summary.close_proposal, None);
    let row = h.store.room(&room).await.unwrap().unwrap();
    assert_eq!(row.state, RoomState::Closed);
    assert_eq!(row.close_proposal, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_clears_the_close_proposal() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let lead = h.id(&room, "lead").await;
    h.hub
        .propose_close(lead.clone(), "done".into())
        .await
        .unwrap();
    let summary = h
        .hub
        .set_room_state(room.clone(), RoomAction::Close)
        .await
        .unwrap();
    assert_eq!(summary.close_proposal, None);
    assert_eq!(
        h.store.room(&room).await.unwrap().unwrap().close_proposal,
        None
    );
    let error = h.hub.answer_close(room.clone(), true).await.unwrap_err();
    assert!(matches!(error, HubError::InvalidArguments(_)), "{error:?}");
    // After a reopen the moderator can propose again.
    h.hub
        .set_room_state(room.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.hub.propose_close(lead, "done now".into()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_stops_the_escalation_and_a_reopen_arms_it_again() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.hub
        .set_room_state(room.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.clock.advance(timeout() * 2);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    assert!(
        !h.room_events(&room)
            .await
            .contains(&RoomEventKind::RoutingEscalated { seq: asked.seq })
    );

    // The reopen arms the deadline again. The time that the room was
    // closed does not count (design-m2 5.4), also after a restart.
    h.hub
        .set_room_state(room.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    h.restart().await;
    h.clock.advance(timeout() - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsRouting);
    h.clock.advance(1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, asked.seq).await, RoutingState::NeedsHuman);
    assert!(
        h.room_events(&room)
            .await
            .contains(&RoomEventKind::RoutingEscalated { seq: asked.seq })
    );
}

// ----- Issue #244: deadlines after a restart, a reopen and a new timeout -----

/// A Continue to rule 4 counts from the Continue. A restart reads the time
/// of the `Continued` room event, so the timeout stays the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_keeps_the_timeout_of_a_continued_message() {
    let mut h = Harness::new().await;
    let room = h.moderated().await;
    let capped = seed_capped(&mut h, &room, "impl", &[]).await;
    // The message is old when the human continues it.
    h.clock.advance(timeout() * 3);
    h.hub.continue_message(room.clone(), capped).await.unwrap();
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsRouting);
    h.restart().await;
    h.settle(&room).await;
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsRouting);
    h.clock.advance(timeout() - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsRouting);
    h.clock.advance(1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, capped).await, RoutingState::NeedsHuman);
}

/// A new `routing_timeout_secs` applies at once to each message that waits,
/// from the same start: a lower one, then a higher one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_timeout_applies_to_the_messages_that_wait() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let first = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let second = h
        .agent(&room, "reviewer", draft(&[], "and who?"))
        .await
        .unwrap();
    let with_timeout = |secs: u32| ai_chatrooms::model::RoomPatch {
        brief: None,
        settings: Some(RoomSettings {
            routing_timeout_secs: secs,
            ..RoomSettings::default()
        }),
    };
    // Higher: the old deadline does not fire.
    let higher = RoomSettings::default().routing_timeout_secs * 2;
    h.hub
        .update_room(room.clone(), with_timeout(higher))
        .await
        .unwrap();
    h.clock.advance(timeout() * 2 - 1);
    h.settle(&room).await;
    assert_eq!(h.state(&room, first.seq).await, RoutingState::NeedsRouting);
    // Lower than the time that passed: each message goes to the human now.
    h.hub
        .update_room(room.clone(), with_timeout(60))
        .await
        .unwrap();
    h.settle(&room).await;
    assert_eq!(h.state(&room, first.seq).await, RoutingState::NeedsHuman);
    assert_eq!(h.state(&room, second.seq).await, RoutingState::NeedsHuman);
}

/// The event of a failed delivery keeps the decision of a routed message
/// (review of PR #241, P2-2): after the last attempt, and at a remove.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_delivery_of_a_routed_message_keeps_the_decision() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.decide_as(
        &room,
        "lead",
        asked.seq,
        route(&["reviewer"], Some("yours")),
    )
    .await
    .unwrap();
    let reviewer = h.id(&room, "reviewer").await;
    for attempt in 0..3 {
        let input = format!("try-{attempt}");
        h.claim(&room, "reviewer", &input).await.unwrap();
        h.sink.take();
        h.hub
            .finish_inputs(
                reviewer.clone(),
                vec![InputId::from(input.as_str())],
                Some(ai_chatrooms::model::TurnId::from(input.as_str())),
                InputOutcome::Retry {
                    count_attempt: true,
                },
            )
            .await
            .unwrap();
    }
    let failed = h.appended(asked.seq);
    let last = failed.last().unwrap();
    assert_eq!(last.failed_for, [reviewer]);
    let decision = last.decision.as_ref().unwrap();
    assert_eq!(decision.note.as_deref(), Some("yours"));

    // A remove: the pending delivery of the routed message fails.
    let next = h
        .agent(&room, "reviewer", draft(&[], "and?"))
        .await
        .unwrap();
    h.decide_as(&room, "human", next.seq, route(&["impl"], None))
        .await
        .unwrap();
    h.sink.take();
    let impl_id = h.id(&room, "impl").await;
    h.hub.remove_member(impl_id.clone()).await.unwrap();
    let failed = h.appended(next.seq);
    let last = failed.last().unwrap();
    assert_eq!(last.failed_for, [impl_id]);
    assert!(last.decision.is_some());
}

/// The lead row of a message, by name.
async fn lead_row(h: &Harness, room: &RoomId, seq: Seq) -> Delivery {
    h.deliveries(room, seq)
        .await
        .into_iter()
        .find(|(name, _)| name == "lead")
        .map(|(_, delivery)| delivery)
        .unwrap()
}

/// Review of PR #257, P2-1: a gate decision of the human (M5: a refusal,
/// an allow, a redirect to another member) closes the re-flagged row of the
/// moderator, with no turn. (The M2 reply decision and the remove of the
/// moderator are removed in M5: `docs/design-m5.md`, sections 9.5 and 13.1.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decision_of_the_human_closes_the_re_flagged_row_of_the_moderator() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let refused = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    let allowed = h
        .agent(&room, "reviewer", draft(&["impl"], "and who?"))
        .await
        .unwrap();
    let routed = h
        .agent(&room, "impl", draft(&[], "which one?"))
        .await
        .unwrap();
    let seqs = [refused.seq, allowed.seq, routed.seq];
    h.claim(&room, "lead", "in-1").await.unwrap();
    h.finish(&room, "lead", "in-1").await;
    for seq in seqs {
        let row = lead_row(&h, &room, seq).await;
        assert_eq!(row.state, DeliveryState::Pending, "#{seq}");
        assert!(row.reflagged, "#{seq}");
    }

    h.decide_as(&room, "human", refused.seq, dismiss("not needed"))
        .await
        .unwrap();
    h.decide_as(&room, "human", allowed.seq, DecisionDraft::Allow)
        .await
        .unwrap();
    h.decide_as(&room, "human", routed.seq, route(&["reviewer"], None))
        .await
        .unwrap();
    for seq in seqs {
        let row = lead_row(&h, &room, seq).await;
        assert_eq!(row.state, DeliveryState::Done, "#{seq}");
        assert_eq!(row.turn_id, None, "#{seq}: no turn took it");
    }
    let lead = h.id(&room, "lead").await;
    let pending = h.store.pending_counts(&room).await.unwrap();
    assert!(
        pending.iter().all(|(member, _)| *member != lead),
        "{pending:?}"
    );
}

/// A route of a re-flagged message to the moderator makes one routed row.
/// M5 (`docs/design-m5.md`, section 4.3): the re-flagged row counts as
/// pending, and the routed row takes its place, so the pending count of the
/// moderator stays 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_of_a_re_flagged_message_to_the_moderator_counts_one_pending_row() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    let asked = h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.claim(&room, "lead", "in-1").await.unwrap();
    h.finish(&room, "lead", "in-1").await;
    let lead = h.id(&room, "lead").await;
    assert!(
        h.store
            .pending_counts(&room)
            .await
            .unwrap()
            .contains(&(lead.clone(), 1))
    );
    h.sink.take();
    h.decide_as(&room, "human", asked.seq, route(&["lead"], Some("yours")))
        .await
        .unwrap();
    let counts: Vec<u32> = h
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == lead => Some(view.pending_deliveries),
            _ => None,
        })
        .collect();
    assert_eq!(counts.last(), Some(&1), "{counts:?}");
    let row = lead_row(&h, &room, asked.seq).await;
    assert_eq!(row.state, DeliveryState::Pending);
    assert!(!row.reflagged && !row.needs_routing);
    let batch = h.claim(&room, "lead", "in-2").await.unwrap();
    assert_eq!(batch.items.len(), 1);
}

/// Review of PR #257, P3-1: the count of the events after a retry is the
/// count of `pending_counts`. M5 (`docs/design-m5.md`, section 4.3): the
/// re-flagged row counts as pending, so a retry that returns it and a new
/// row gives 2.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_counts_the_re_flagged_row_as_pending() {
    let h = Harness::new().await;
    let room = h.moderated().await;
    h.agent(&room, "impl", draft(&[], "who?")).await.unwrap();
    h.claim(&room, "lead", "in-1").await.unwrap();
    h.finish(&room, "lead", "in-1").await;
    h.human(&room, draft(&["lead"], "status?")).await.unwrap();
    let batch = h.claim(&room, "lead", "in-2").await.unwrap();
    assert_eq!(batch.items.len(), 2);
    h.sink.take();
    let lead = h.id(&room, "lead").await;
    h.hub
        .finish_inputs(
            lead.clone(),
            vec![InputId::from("in-2")],
            Some(ai_chatrooms::model::TurnId::from("in-2")),
            InputOutcome::Retry {
                count_attempt: false,
            },
        )
        .await
        .unwrap();
    let counts: Vec<u32> = h
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == lead => Some(view.pending_deliveries),
            _ => None,
        })
        .collect();
    let store_count = h
        .store
        .pending_counts(&room)
        .await
        .unwrap()
        .into_iter()
        .find(|(member, _)| *member == lead)
        .map_or(0, |(_, count)| count);
    assert_eq!(store_count, 2);
    assert_eq!(counts.last(), Some(&store_count), "{counts:?}");
}
