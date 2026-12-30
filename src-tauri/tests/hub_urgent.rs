//! The M4 hub through the real hub (`docs/design-m4.md`, sections 7.4, 8.3
//! and 13.3; issue #321): the urgent post and its refusals, the urgent
//! claim, Delete room, and the size limits of the commands.
//!
//! Each test uses the real hub task and the real store on a temporary
//! database, a `RecordingSink` and a recording `SupervisorLink`. The hub
//! emits and signals before it answers, so a test that has the answer sees
//! the effects. No test needs a CLI.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::compact_member_with;
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::FakeProvider;
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::validate::MAX_KEEP_BYTES;
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, PostOrigin, SupervisorLink, TurnBatch, spawn_hub,
};
use ai_chatrooms::model::{
    ContextRequest, DeliveryState, InputId, Member, MemberId, MemberKind, MessageDraft,
    MessageKind, NewAgent, NewRoom, PermissionPreset, ProviderId, Room, RoomAction, RoomId,
    RoomPatch, RoomSettings, RoomState, TurnId,
};
use ai_chatrooms::state::{Core, CoreParts};
use ai_chatrooms::store::{DATABASE_FILE, InputOutcome, Store};
use ai_chatrooms::supervisor::{SupervisorCommand, supervisor_channel};

/// A call of the hub to the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signal {
    Added(MemberId),
    Wake(MemberId),
    Stop(MemberId, bool),
    Urgent(MemberId),
    Other,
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

    fn member_edited(&self, _member: MemberId) {
        self.push(Signal::Other);
    }

    fn urgent(&self, member: MemberId) {
        self.push(Signal::Urgent(member));
    }
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    link: Arc<RecordingLink>,
    sink: Arc<RecordingSink>,
    hub: HubHandle,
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
        permission_preset: PermissionPreset::FullAuto,
        context_policy: None,
        compact_threshold: None,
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

fn urgent(to: &[&str], body: &str) -> MessageDraft {
    MessageDraft {
        urgent: true,
        ..draft(to, body)
    }
}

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

    /// A running room with the agents `impl` and `review` and the moderator
    /// `lead`. The events and signals of the create are forgotten.
    async fn room_with(&self, name: &str, settings: RoomSettings) -> Room {
        let spec = NewRoom {
            full_auto: false,
            name: name.into(),
            brief: "the first brief".into(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            base_branch: None,
            settings,
            agents: vec![
                agent("impl"),
                agent("review"),
                NewAgent {
                    is_moderator: true,
                    ..agent("lead")
                },
            ],
            moderator: None,
        }
        // M5 (`docs/design-m5.md`, section 13.3): the marked agent `lead`
        // moves to `moderator`. Its row stays after the agents.
        .upgraded();
        let snapshot = self.hub.create_room(spec).await.unwrap();
        self.sink.take();
        self.link.take();
        self.room_row(&snapshot.room.id).await
    }

    async fn room(&self) -> Room {
        self.room_with("billing", RoomSettings::default()).await
    }

    async fn room_row(&self, id: &RoomId) -> Room {
        self.store.room(id).await.unwrap().unwrap()
    }

    async fn id(&self, room: &Room, name: &str) -> MemberId {
        self.store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
            .id
    }

    async fn human_post(&self, room: &Room, draft: MessageDraft) -> Result<(), HubError> {
        self.hub
            .post(
                PostOrigin::Human {
                    room: room.id.clone(),
                },
                draft,
            )
            .await
            .map(|_| ())
    }

    async fn message_count(&self, room: &Room) -> usize {
        self.store
            .messages(&room.id, None, 1000, None)
            .await
            .unwrap()
            .len()
    }

    async fn claim(&self, member: &MemberId, input: &str) -> Claim {
        self.hub
            .claim_deliveries(member.clone(), InputId::from(input))
            .await
            .unwrap()
    }

    async fn claim_urgent(&self, member: &MemberId, input: &str) -> Claim {
        self.hub
            .claim_urgent(member.clone(), InputId::from(input))
            .await
            .unwrap()
    }

    async fn pending(&self, room: &Room) -> BTreeMap<MemberId, u32> {
        self.store
            .pending_counts(&room.id)
            .await
            .unwrap()
            .into_iter()
            .collect()
    }

    async fn set_state(&self, room: &Room, action: RoomAction) {
        self.hub
            .set_room_state(room.id.clone(), action)
            .await
            .unwrap();
        self.sink.take();
        self.link.take();
    }
}

fn batch(claim: Claim) -> TurnBatch {
    match claim {
        Claim::Batch(batch) => batch,
        other => panic!("no batch: {other:?}"),
    }
}

fn bodies(batch: &TurnBatch) -> Vec<&str> {
    batch.items.iter().map(|item| item.body.as_str()).collect()
}

fn text_of(error: HubError) -> String {
    match error {
        HubError::InvalidArguments(text) => text,
        other => panic!("not InvalidArguments: {other:?}"),
    }
}

// ----- The urgent post (section 7.4) -----

/// Each refusal of section 7.4 through the real hub: the hub stores
/// nothing, emits nothing and signals nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_refusal_of_an_urgent_post_stores_nothing() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;

    let mut refused = vec![
        (
            urgent(&[], "no recipient"),
            "an urgent message needs a recipient",
        ),
        (
            urgent(&["human"], "only the sender"),
            "an urgent message needs a recipient",
        ),
        (
            MessageDraft {
                kind: Some(MessageKind::Fyi),
                ..urgent(&["impl"], "for your information")
            },
            "an fyi message cannot be urgent; select another kind",
        ),
    ];
    for (draft, text) in refused.drain(..) {
        let error = h.human_post(&room, draft).await.unwrap_err();
        assert_eq!(text_of(error), text);
    }
    // An urgent draft from an agent (the bus never sends one).
    let error = h
        .hub
        .post(
            PostOrigin::Member(impl_id),
            urgent(&["review"], "from an agent"),
        )
        .await
        .unwrap_err();
    assert_eq!(text_of(error), "only the human can send an urgent message");

    // A paused room.
    h.set_state(&room, RoomAction::Pause).await;
    let error = h
        .human_post(&room, urgent(&["impl"], "paused"))
        .await
        .unwrap_err();
    assert_eq!(
        text_of(error),
        "an urgent message needs a running room; resume the room first"
    );
    // A closed room refuses each send (rule 1).
    h.set_state(&room, RoomAction::Close).await;
    let error = h
        .human_post(&room, urgent(&["impl"], "closed"))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::RoomClosed), "{error:?}");

    assert_eq!(h.message_count(&room).await, 0);
    assert!(h.sink.take().is_empty());
    assert!(h.link.take().is_empty());
}

/// An urgent post through the real hub and its routing: each agent
/// recipient gets `wake`, then `urgent`; the human gets neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_urgent_post_gives_wake_then_urgent_for_each_agent_recipient() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    let review_id = h.id(&room, "review").await;

    h.human_post(&room, urgent(&["impl", "review", "human"], "stop"))
        .await
        .unwrap();
    let message = h.store.messages(&room.id, None, 10, None).await.unwrap();
    assert!(message[0].urgent);
    assert_eq!(
        h.link.take(),
        [
            Signal::Wake(impl_id.clone()),
            Signal::Wake(review_id.clone()),
            Signal::Urgent(impl_id),
            Signal::Urgent(review_id),
        ]
    );

    // A normal post gives no `urgent`.
    h.human_post(&room, draft(&["impl"], "normal"))
        .await
        .unwrap();
    assert!(
        !h.link
            .take()
            .iter()
            .any(|signal| matches!(signal, Signal::Urgent(_)))
    );
}

/// An urgent message to `@all` goes to each agent of the room, also the
/// moderator, as each message to `@all` (PRD 7.2).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_urgent_post_to_all_reaches_each_agent() {
    let h = Harness::new().await;
    let room = h.room().await;
    let agents = [
        h.id(&room, "impl").await,
        h.id(&room, "review").await,
        h.id(&room, "lead").await,
    ];
    h.human_post(&room, urgent(&["@all"], "everyone stop"))
        .await
        .unwrap();
    let signals = h.link.take();
    let urgents: Vec<&Signal> = signals
        .iter()
        .filter(|signal| matches!(signal, Signal::Urgent(_)))
        .collect();
    assert_eq!(urgents.len(), 3, "{signals:?}");
    for id in &agents {
        let wake = signals
            .iter()
            .position(|signal| *signal == Signal::Wake(id.clone()))
            .unwrap();
        let urgent = signals
            .iter()
            .position(|signal| *signal == Signal::Urgent(id.clone()))
            .unwrap();
        assert!(wake < urgent, "{signals:?}");
    }
    let pending = h.pending(&room).await;
    for id in &agents {
        assert_eq!(pending.get(id), Some(&1));
    }
}

// ----- The urgent claim -----

/// The urgent claim takes only the urgent deliveries and leaves the others
/// `pending`. The batch has `items` only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_urgent_claim_takes_only_urgent_deliveries() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    h.human_post(&room, draft(&["impl"], "normal one"))
        .await
        .unwrap();
    h.human_post(&room, urgent(&["impl"], "urgent one"))
        .await
        .unwrap();
    h.human_post(&room, draft(&["impl"], "normal two"))
        .await
        .unwrap();
    h.sink.take();

    let steer = batch(h.claim_urgent(&impl_id, "steer-1").await);
    assert_eq!(bodies(&steer), ["urgent one"]);
    assert_eq!(steer.roster, None);
    assert_eq!(steer.brief, None);
    assert_eq!(steer.you, None);
    // The UI gets the new pending count.
    let events = h.sink.take();
    assert!(
        events.iter().any(|event| matches!(
            event,
            UiEvent::MemberChanged(view) if view.id == impl_id && view.pending_deliveries == 2
        )),
        "{events:?}"
    );
    assert_eq!(h.pending(&room).await.get(&impl_id), Some(&2));
    // Nothing more is urgent.
    assert_eq!(h.claim_urgent(&impl_id, "steer-2").await, Claim::Nothing);
    // The next turn takes the normal deliveries.
    let turn = batch(h.claim(&impl_id, "turn-1").await);
    assert_eq!(bodies(&turn), ["normal one", "normal two"]);
}

/// A paused room gives no urgent claim; the delivery stays `pending`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_room_gives_no_urgent_claim() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    h.human_post(&room, urgent(&["impl"], "urgent"))
        .await
        .unwrap();
    h.set_state(&room, RoomAction::Pause).await;
    assert_eq!(h.claim_urgent(&impl_id, "steer-1").await, Claim::Nothing);
    assert_eq!(h.pending(&room).await.get(&impl_id), Some(&1));
    h.set_state(&room, RoomAction::Resume).await;
    assert_eq!(
        bodies(&batch(h.claim_urgent(&impl_id, "steer-1").await)),
        ["urgent"]
    );
}

/// A steer starts no turn, so the turn slots do not hold it (PRD 7.5):
/// with one turn slot taken by another agent, the urgent claim passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_urgent_claim_has_no_turn_gate() {
    let h = Harness::new().await;
    let settings = RoomSettings {
        concurrent_turns: Some(1),
        ..RoomSettings::default()
    };
    let room = h.room_with("billing", settings).await;
    let impl_id = h.id(&room, "impl").await;
    let review_id = h.id(&room, "review").await;
    h.human_post(&room, draft(&["impl"], "work")).await.unwrap();
    batch(h.claim(&impl_id, "turn-1").await);
    h.human_post(&room, urgent(&["review"], "urgent"))
        .await
        .unwrap();
    assert!(matches!(
        h.claim(&review_id, "turn-2").await,
        Claim::Held(_)
    ));
    assert_eq!(
        bodies(&batch(h.claim_urgent(&review_id, "steer-1").await)),
        ["urgent"]
    );
}

/// The batch of a steer carries no revision parts, and `finish_revs`
/// writes nothing for it: the new brief reaches the agent in its next
/// delivery turn (design-m2 7.1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_steer_batch_carries_no_revisions_and_its_finish_writes_none() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    h.hub
        .update_room(
            room.id.clone(),
            RoomPatch {
                brief: Some("the second brief".into()),
                settings: None,
            },
        )
        .await
        .unwrap();
    let seen = h.store.member(&impl_id).await.unwrap().unwrap().seen;
    h.human_post(&room, urgent(&["impl"], "urgent"))
        .await
        .unwrap();
    let steer = batch(h.claim_urgent(&impl_id, "steer-1").await);
    assert_eq!(steer.brief, None);
    h.hub
        .finish_inputs(
            impl_id.clone(),
            vec![InputId::from("steer-1")],
            Some(TurnId::from("turn-1")),
            InputOutcome::Done,
        )
        .await
        .unwrap();
    assert_eq!(h.store.member(&impl_id).await.unwrap().unwrap().seen, seen);
    // The next delivery turn carries the brief.
    h.human_post(&room, draft(&["impl"], "normal"))
        .await
        .unwrap();
    let turn = batch(h.claim(&impl_id, "turn-2").await);
    assert_eq!(turn.brief.as_deref(), Some("the second brief"));
}

/// One `FinishInputs` with the turn input and a steered input counts one
/// turn of the room budget (section 7.4), and both inputs end `done`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_finish_of_a_turn_and_its_steer_counts_one_turn() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    h.human_post(&room, draft(&["impl"], "work")).await.unwrap();
    batch(h.claim(&impl_id, "turn-input").await);
    h.human_post(&room, urgent(&["impl"], "change course"))
        .await
        .unwrap();
    batch(h.claim_urgent(&impl_id, "steer-input").await);
    let before = h.room_row(&room.id).await.turns_used;
    h.hub
        .finish_inputs(
            impl_id.clone(),
            vec![InputId::from("turn-input"), InputId::from("steer-input")],
            Some(TurnId::from("turn-1")),
            InputOutcome::Done,
        )
        .await
        .unwrap();
    assert_eq!(h.room_row(&room.id).await.turns_used, before + 1);
    for seq in [1, 2] {
        let deliveries = h.store.deliveries(&room.id, seq).await.unwrap();
        assert_eq!(deliveries[0].state, DeliveryState::Done, "#{seq}");
    }
}

// ----- Delete room (section 8.3) -----

/// A room that is not closed is refused, with no change; the hub calls no
/// supervisor method.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_of_a_running_or_paused_room_is_refused() {
    let h = Harness::new().await;
    let room = h.room().await;
    h.human_post(&room, draft(&["impl"], "work")).await.unwrap();
    h.sink.take();
    h.link.take();
    for (state, action) in [
        (RoomState::Running, None),
        (RoomState::Paused, Some(RoomAction::Pause)),
    ] {
        if let Some(action) = action {
            h.set_state(&room, action).await;
        }
        let error = h.hub.delete_room(room.id.clone()).await.unwrap_err();
        assert!(
            matches!(error, HubError::InvalidRoomState { state: s } if s == state),
            "{error:?}"
        );
        assert!(h.store.room(&room.id).await.unwrap().is_some());
        assert_eq!(h.message_count(&room).await, 1);
    }
    assert!(h.sink.take().is_empty());
    assert!(h.link.take().is_empty());
    let error = h
        .hub
        .delete_room(RoomId::from("nowhere"))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::RoomNotFound(_)), "{error:?}");
}

/// A closed room goes with each of its rows; `room://deleted` goes out;
/// the other room is unchanged. The hub calls no supervisor method.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delete_of_a_closed_room_removes_it_and_keeps_the_other_room() {
    let h = Harness::new().await;
    let room = h.room().await;
    let other = h.room_with("other", RoomSettings::default()).await;
    let members: Vec<MemberId> = h
        .store
        .members(&room.id)
        .await
        .unwrap()
        .into_iter()
        .map(|member: Member| member.id)
        .collect();
    h.human_post(&room, draft(&["impl", "review"], "work"))
        .await
        .unwrap();
    h.human_post(&other, draft(&["impl"], "other work"))
        .await
        .unwrap();
    // An undecided message: the moderator gets it, and its deadline runs.
    h.human_post(&room, draft(&[], "who takes this?"))
        .await
        .unwrap();
    h.set_state(&room, RoomAction::Close).await;
    let other_members = h.store.members(&other.id).await.unwrap();
    let other_pending = h.pending(&other).await;

    let deleted = h.hub.delete_room(room.id.clone()).await.unwrap();
    assert_eq!(
        deleted
            .members
            .iter()
            .collect::<std::collections::BTreeSet<_>>(),
        members.iter().collect()
    );
    assert!(deleted.worktrees.is_empty());
    assert_eq!(
        h.sink.take(),
        [UiEvent::RoomDeleted(ai_chatrooms::model::RoomDeleted {
            room_id: room.id.clone()
        })]
    );
    assert!(
        h.link.take().is_empty(),
        "the hub calls no supervisor method"
    );
    assert!(h.store.room(&room.id).await.unwrap().is_none());
    assert!(h.store.members(&room.id).await.unwrap().is_empty());
    assert_eq!(h.message_count(&room).await, 0);
    for id in &members {
        assert!(h.store.member(id).await.unwrap().is_none());
    }
    // The other room is unchanged, and the hub still serves it.
    assert_eq!(h.store.members(&other.id).await.unwrap(), other_members);
    assert_eq!(h.pending(&other).await, other_pending);
    assert_eq!(h.message_count(&other).await, 1);
    let other_impl = h.id(&other, "impl").await;
    assert_eq!(
        bodies(&batch(h.claim(&other_impl, "turn-1").await)),
        ["other work"]
    );
    // A second delete finds no room.
    let error = h.hub.delete_room(room.id.clone()).await.unwrap_err();
    assert!(matches!(error, HubError::RoomNotFound(_)), "{error:?}");
    // A new room may take the name again.
    let again = h.room().await;
    assert_eq!(again.name, "billing");
    assert!(
        h.store
            .members(&again.id)
            .await
            .unwrap()
            .iter()
            .any(|member| member.kind == MemberKind::Human)
    );
}

// ----- The keep text limit of `compact_member` (section 13.3) -----

/// A core with the real hub and a supervisor that records each `Context`
/// request and answers it.
async fn core_with_context(h: &Harness) -> (Core, Arc<Mutex<Vec<ContextRequest>>>) {
    let (supervisors, mut rx) = supervisor_channel();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Some(command) = rx.recv().await {
            if let SupervisorCommand::Context { request, reply, .. } = command {
                record
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(request);
                let _ = reply.send(Ok(()));
            }
        }
    });
    let events: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let (factory, _control) = FakeProvider::new("test-provider");
    let factories: Vec<Arc<dyn DriverFactory>> = vec![factory];
    let options =
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from("test-provider")]);
    let providers = ProviderService::start_with(
        factories,
        h.store.clone(),
        Arc::clone(&events),
        ai_chatrooms::process::ProcessManager::without_watchdog(h.store.process_log()),
        options,
    )
    .await;
    let parts = CoreParts::new(
        "AI Chatrooms test",
        "0.0.0",
        h.store.clone(),
        h.hub.clone(),
        supervisors,
        providers,
        events,
    );
    (Core::from_parts(parts), seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compact_member_refuses_a_keep_text_over_4_kb() {
    let h = Harness::new().await;
    let room = h.room().await;
    let impl_id = h.id(&room, "impl").await;
    let (core, seen) = core_with_context(&h).await;

    let error = compact_member_with(&core, impl_id.clone(), Some("k".repeat(MAX_KEEP_BYTES + 1)))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(
        error.message,
        format!(
            "the keep text has {} bytes; the limit is {MAX_KEEP_BYTES} bytes",
            MAX_KEEP_BYTES + 1
        )
    );
    assert!(seen.lock().unwrap().is_empty());

    let at = "k".repeat(MAX_KEEP_BYTES);
    compact_member_with(&core, impl_id.clone(), Some(at.clone()))
        .await
        .unwrap();
    compact_member_with(&core, impl_id, None).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ContextRequest::Compact { keep: Some(at) },
            ContextRequest::Compact { keep: None },
        ]
    );
}

/// The size limits of the room commands through the real hub: the brief of
/// `update_room` (section 13.3), at its limit and one byte over it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn update_room_refuses_a_brief_over_the_limit() {
    let h = Harness::new().await;
    let room = h.room().await;
    let limit = ai_chatrooms::hub::validate::MAX_BRIEF_BYTES;
    let patch = |brief: String| RoomPatch {
        brief: Some(brief),
        settings: None,
    };
    let error = h
        .hub
        .update_room(room.id.clone(), patch("b".repeat(limit + 1)))
        .await
        .unwrap_err();
    assert!(matches!(error, HubError::InvalidSettings(_)), "{error:?}");
    assert_eq!(
        error.to_string(),
        format!(
            "the brief has {} bytes; the limit is {limit} bytes",
            limit + 1
        )
    );
    assert_eq!(h.room_row(&room.id).await.brief, "the first brief");
    let summary = h
        .hub
        .update_room(room.id.clone(), patch("b".repeat(limit)))
        .await
        .unwrap();
    assert_eq!(summary.id, room.id);
    assert_eq!(h.room_row(&room.id).await.brief.len(), limit);
}
