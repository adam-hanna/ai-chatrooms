//! Exactly one moderator, through the real hub (`docs/design-m5.md`, sections 9.1, 10.2, 12.2 and 13; issue 3.1): the
//! rules of section 13.1, `SetModerator` (an add and a replace), the replace
//! of a moderator of an earlier version (section 13.6), the undecided
//! messages of the human of an earlier version (section 13.8), the edit
//! rules of the moderator and the prompt limit of a room.
//!
//! Each test runs the real hub task on a temporary database, with a manual
//! wall clock that the hub and the store share, a recording
//! `SupervisorLink` and a recording event sink. The test plays the
//! supervisor. No test needs a CLI. A room of an earlier version has the rows
//! of the M4 hub (`common::earlier`): [`Earlier`] writes them with the hub
//! writer before the first start of the hub, and its messages follow the
//! routing rules of M2. A stored fact that no command writes (a delivery
//! state, a fault in a write) comes from a second connection to the database
//! of the test.

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::clock::{SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{
    Claim, HubError, HubHandle, HubOptions, ItemRouting, PostOrigin, SupervisorLink, spawn_hub_with,
};
use ai_chatrooms::model::{
    AgentSettings, ApprovalState, CatchUp, CatchUpKind, DecisionDraft, Delivery, DeliveryState,
    InputId, MAX_ROSTER_PROMPT_BYTES, MODERATOR_ROLE, Member, MemberId, MemberKind, MemberState,
    MemberStatus, MessageDraft, ModeratorSettings, NewAgent, NewApproval, NewMember, NewModerator,
    NewRoom, NewRule, PermissionId, PermissionPreset, ProviderId, Room, RoomAction, RoomEventKind,
    RoomSettings, RoomState, RoutingState, Seq, SessionId, SessionOrigin, UnixMillis,
};
use ai_chatrooms::store::{DATABASE_FILE, HubWriter, InputOutcome, Store};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The name of the moderator.
const LEAD: &str = "lead";

/// The time limit of the gate in the default settings, in milliseconds.
const TIME_LIMIT: UnixMillis = 300_000;

/// The largest prompt of one agent (`MAX_PROMPT_BYTES`, M4).
const PROMPT: usize = 32 * 1024;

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

/// The signals of the hub, in order.
#[derive(Default)]
struct Link {
    signals: Mutex<Vec<(&'static str, MemberId)>>,
}

impl Link {
    fn push(&self, signal: &'static str, member: MemberId) {
        self.signals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((signal, member));
    }

    /// The signals of these kinds since the last take.
    fn take(&self, kinds: &[&str]) -> Vec<(&'static str, MemberId)> {
        std::mem::take(&mut *self.signals.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .filter(|(kind, _)| kinds.contains(kind))
            .collect()
    }
}

impl SupervisorLink for Link {
    fn member_added(&self, member: MemberId) {
        self.push("added", member);
    }

    fn wake(&self, member: MemberId) {
        self.push("wake", member);
    }

    fn stop_member(&self, member: MemberId, _end_session: bool) {
        self.push("stop", member);
    }

    fn member_replaced(&self, member: MemberId) {
        self.push("replaced", member);
    }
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

fn moderator(name: &str, provider: &str, prompt: &str) -> NewModerator {
    NewModerator {
        name: name.into(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from(provider),
            model: None,
            effort: None,
            prompt: prompt.into(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

/// Room settings with no duplicate check and a high waiting limit.
fn open_settings() -> RoomSettings {
    RoomSettings {
        duplicate_window_secs: 0,
        waiting_per_agent: Some(50),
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

fn spec(dir: &Path, agents: Vec<NewAgent>, moderator: Option<NewModerator>) -> NewRoom {
    NewRoom {
        full_auto: false,
        name: "room".into(),
        brief: String::new(),
        repo_path: dir.to_string_lossy().into_owned(),
        base_branch: None,
        settings: open_settings(),
        agents,
        moderator,
    }
}

/// The rows of a room that a failed write must leave as they are.
async fn snapshot(store: &Store, room: &Room) -> String {
    let row = store.room(&room.id).await.unwrap();
    let members = store.members(&room.id).await.unwrap();
    let messages = store.messages(&room.id, None, 1_000, None).await.unwrap();
    let mut deliveries = Vec::new();
    for message in &messages {
        deliveries.push(store.deliveries(&room.id, message.seq).await.unwrap());
    }
    let events = store.room_events(&room.id, None, 1_000).await.unwrap();
    format!("{row:?}\n{members:?}\n{messages:?}\n{deliveries:?}\n{events:?}")
}

impl Harness {
    /// A running room of M5 with these agents and the moderator `lead`.
    async fn moderated(agents: &[&str]) -> Self {
        let agents = agents.iter().map(|name| new_agent(name)).collect();
        Self::created(agents, moderator(LEAD, "fake", "keep order")).await
    }

    /// A running room of M5 from `CreateRoom` with these agents and this
    /// moderator.
    async fn created(agents: Vec<NewAgent>, moderator: NewModerator) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let writer = store.take_hub_writer().unwrap();
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, task) = spawn(&store, &clock, &link, &sink, writer);
        let snapshot = hub
            .create_room(spec(dir.path(), agents, Some(moderator)))
            .await
            .unwrap();
        let room = store.room(&snapshot.room.id).await.unwrap().unwrap();
        let h = Self {
            dir,
            store,
            clock,
            link,
            sink,
            hub,
            task,
            room,
        };
        h.all_idle().await;
        h
    }

    async fn all_idle(&self) {
        for member in self.store.members(&self.room.id).await.unwrap() {
            if member.kind == MemberKind::Agent && member.removed_at.is_none() {
                self.hub
                    .set_member_status(member.id, MemberStatus::new(MemberState::Idle))
                    .await
                    .unwrap();
            }
        }
        self.link.take(&[]);
        self.sink.take();
    }

    /// A stop and a start of the core: `recover`, then a new hub task.
    async fn restart(&mut self) {
        let mut writer = self.stop().await;
        writer.recover().await.unwrap();
        self.spawn_with(writer);
        self.hub.ready().await.unwrap();
    }

    /// A start of a new hub task on this writer, with no `recover`.
    fn spawn_with(&mut self, writer: HubWriter) {
        let (hub, task) = spawn(&self.store, &self.clock, &self.link, &self.sink, writer);
        self.hub = hub;
        self.task = task;
    }

    /// Stops the hub task and opens the store again. Returns its hub
    /// writer.
    async fn stop(&mut self) -> HubWriter {
        self.hub.shutdown().await;
        (&mut self.task).await.unwrap();
        self.store.close().await;
        self.store = open_store(self.dir.path(), &self.clock).await;
        self.store.take_hub_writer().unwrap()
    }

    async fn moderators(&self) -> Vec<Member> {
        self.store
            .members(&self.room.id)
            .await
            .unwrap()
            .into_iter()
            .filter(|member| member.is_moderator && member.removed_at.is_none())
            .collect()
    }

    fn human(&self) -> PostOrigin {
        PostOrigin::Human {
            room: self.room.id.clone(),
        }
    }

    async fn agent_post(&self, from: &str, to: &[&str], body: &str) -> Seq {
        let origin = PostOrigin::Member(self.id(from).await);
        self.hub.post(origin, draft(to, body)).await.unwrap().seq
    }

    async fn human_post(&self, to: &[&str], body: &str) -> Seq {
        self.hub
            .post(self.human(), draft(to, body))
            .await
            .unwrap()
            .seq
    }

    async fn set(&self, moderator: NewModerator) -> Result<(), HubError> {
        self.hub
            .set_moderator(self.room.id.clone(), moderator)
            .await
            .map(drop)
    }

    async fn claim(&self, name: &str, input: &str) -> Claim {
        let id = self.id(name).await;
        self.hub
            .claim_deliveries(id, InputId::from(input))
            .await
            .unwrap()
    }

    /// Waits until a condition holds (the timer of the hub task runs).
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

    /// An open session row of the moderator with `replace_count` 0.
    async fn open_session_of_lead(&self, id: &str) {
        let lead = self.id(LEAD).await;
        self.store
            .supervisor()
            .open_session(
                &lead,
                &SessionId::from(id),
                SessionOrigin::Started,
                ai_chatrooms::model::Route::Subscription,
                0,
            )
            .await
            .unwrap();
    }
}

/// The reads and the SQL of a test on the rows of its room, before and after
/// the first start of the hub.
trait Rows {
    fn store(&self) -> &Store;
    fn room(&self) -> &Room;
    fn dir(&self) -> &Path;

    async fn member(&self, name: &str) -> Member {
        self.store()
            .members(&self.room().id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
    }

    async fn id(&self, name: &str) -> MemberId {
        self.member(name).await.id
    }

    async fn state(&self, seq: Seq) -> RoutingState {
        self.store()
            .messages(&self.room().id, Some(seq - 1), 1, None)
            .await
            .unwrap()
            .remove(0)
            .routing_state
    }

    async fn deliveries(&self, seq: Seq) -> Vec<Delivery> {
        self.store().deliveries(&self.room().id, seq).await.unwrap()
    }

    async fn delivery_to(&self, seq: Seq, name: &str) -> Option<Delivery> {
        let id = self.id(name).await;
        self.deliveries(seq)
            .await
            .into_iter()
            .find(|delivery| delivery.recipient == id)
    }

    async fn room_row(&self) -> Room {
        self.store().room(&self.room().id).await.unwrap().unwrap()
    }

    async fn room_events(&self) -> Vec<RoomEventKind> {
        self.store()
            .room_events(&self.room().id, None, 1_000)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    /// Runs SQL on a second connection to the database of the test.
    async fn sql(&self, statements: &[String]) {
        use sqlx::sqlite::SqliteConnectOptions;
        let options = SqliteConnectOptions::new()
            .filename(self.dir().join(DATABASE_FILE))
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

    /// Sets the state of the delivery of `seq` to `name`.
    async fn set_delivery(&self, seq: Seq, name: &str, set: &str) {
        let id = self.id(name).await;
        self.sql(&[format!(
            "UPDATE deliveries SET {set} WHERE room_id = '{}' AND seq = {seq} AND recipient = '{id}'",
            self.room().id
        )])
        .await;
    }

    async fn fault(&self, name: &str) {
        self.sql(&[format!("INSERT INTO test_fault (name) VALUES ('{name}')")])
            .await;
    }

    async fn no_fault(&self) {
        self.sql(&["DELETE FROM test_fault".to_owned()]).await;
    }
}

impl Rows for Harness {
    fn store(&self) -> &Store {
        &self.store
    }
    fn room(&self) -> &Room {
        &self.room
    }
    fn dir(&self) -> &Path {
        self.dir.path()
    }
}

/// A room of an earlier version before the first start of the hub of M5:
/// the rows of the M4 hub (`common::earlier`), with these agents (one of
/// them can be marked as the M2 moderator). Its messages follow the routing
/// rules of M2. [`Earlier::start`] is the first start of the core on M5.
struct Earlier {
    dir: tempfile::TempDir,
    store: Store,
    clock: Arc<ManualClock>,
    writer: HubWriter,
    room: Room,
}

impl Rows for Earlier {
    fn store(&self) -> &Store {
        &self.store
    }
    fn room(&self) -> &Room {
        &self.room
    }
    fn dir(&self) -> &Path {
        self.dir.path()
    }
}

impl Earlier {
    async fn new(agents: Vec<NewAgent>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        let room =
            common::earlier::earlier_room(&mut writer, spec(dir.path(), agents, None), clock.now())
                .await;
        Self {
            dir,
            store,
            clock,
            writer,
            room,
        }
    }

    async fn agent_post(&mut self, from: &str, to: &[&str], body: &str) -> Seq {
        common::earlier::earlier_post(&mut self.writer, &self.store, &self.room.id, from, to, body)
            .await
    }

    async fn human_post(&mut self, to: &[&str], body: &str) -> Seq {
        self.agent_post("human", to, body).await
    }

    async fn close(&mut self) {
        self.writer
            .set_room_state(&self.room.id, RoomState::Closed, None)
            .await
            .unwrap();
    }

    /// The first start of the core on M5: `recover`, then the hub task.
    async fn start(mut self) -> Harness {
        self.writer.recover().await.unwrap();
        self.start_with_no_recover().await
    }

    /// The first start of the hub of M5 on the writer, with no `recover`.
    async fn start_with_no_recover(self) -> Harness {
        let link = Arc::new(Link::default());
        let sink = Arc::new(RecordingSink::new());
        let (hub, task) = spawn(&self.store, &self.clock, &link, &sink, self.writer);
        hub.ready().await.unwrap();
        let room = self.store.room(&self.room.id).await.unwrap().unwrap();
        Harness {
            dir: self.dir,
            store: self.store,
            clock: self.clock,
            link,
            sink,
            hub,
            task,
            room,
        }
    }
}

/// The `room://event` kinds in these events.
fn event_kinds(events: &[UiEvent]) -> Vec<RoomEventKind> {
    events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomEvent(view) => Some(view.kind.clone()),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The rules of section 13.1: one test for each row

/// "A new room has a moderator": `CreateRoom` refuses a spec with no
/// moderator, also a spec of an earlier version with a marked agent, and
/// writes nothing.
#[tokio::test]
async fn a_new_room_has_a_moderator() {
    let h = Harness::moderated(&["a"]).await;
    let mut marked = new_agent("lead2");
    marked.is_moderator = true;
    for agents in [vec![new_agent("b")], vec![marked, new_agent("b")]] {
        let mut spec = spec(h.dir.path(), agents, None);
        spec.name = "second".into();
        assert!(matches!(
            h.hub.create_room(spec).await,
            Err(HubError::ModeratorRequired)
        ));
    }
    assert_eq!(h.store.rooms().await.unwrap().len(), 1);
    // The moderator row of section 13.2.
    let lead = h.member(LEAD).await;
    assert!(lead.is_moderator);
    assert_eq!(lead.role, MODERATOR_ROLE);
    assert_eq!(lead.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(
        (lead.cwd, lead.worktree_path, lead.adopt_session),
        (None, None, None)
    );
}

/// "A room has at most one": `SetModerator` changes the row that exists, and
/// `AddMember` of a marked agent is refused.
#[tokio::test]
async fn a_room_has_at_most_one_moderator() {
    let h = Harness::moderated(&["a"]).await;
    let before = h.member(LEAD).await;
    h.set(moderator(LEAD, "fake-2", "new")).await.unwrap();
    let moderators = h.moderators().await;
    assert_eq!(moderators.len(), 1);
    assert_eq!(moderators[0].id, before.id);
    let mut marked = new_agent("second");
    marked.is_moderator = true;
    let joiner = NewMember {
        agent: marked,
        catch_up: CatchUp::default(),
        adopt: None,
    };
    let result = h.hub.add_member(h.room.id.clone(), joiner).await;
    assert!(
        matches!(result, Err(HubError::InvalidRoom(_))),
        "{result:?}"
    );
    assert_eq!(h.moderators().await.len(), 1);
}

/// "The moderator is never removed": `RemoveMember` of the moderator is
/// `ModeratorRequired`, and nothing changes. An agent can still be removed.
#[tokio::test]
async fn the_moderator_is_never_removed() {
    let h = Harness::moderated(&["a", "b"]).await;
    let before = snapshot(&h.store, &h.room).await;
    let result = h.hub.remove_member(h.id(LEAD).await).await;
    assert!(
        matches!(result, Err(HubError::ModeratorRequired)),
        "{result:?}"
    );
    assert_eq!(snapshot(&h.store, &h.room).await, before);
    assert!(h.link.take(&["stop"]).is_empty());
    h.hub.remove_member(h.id("b").await).await.unwrap();
}

/// "No agent is marked later": `CreateRoom` refuses a marked agent next to
/// the moderator, and `AddMember` a marked agent. `EditMember` has no field
/// for the mark (`AgentSettings`).
#[tokio::test]
async fn no_agent_is_marked_later() {
    let h = Harness::moderated(&["a"]).await;
    let mut marked = new_agent("b");
    marked.is_moderator = true;
    let mut spec = spec(
        h.dir.path(),
        vec![marked.clone()],
        Some(moderator("m", "fake", "")),
    );
    spec.name = "second".into();
    assert!(matches!(
        h.hub.create_room(spec).await,
        Err(HubError::InvalidRoom(_))
    ));
    let joiner = NewMember {
        agent: marked,
        catch_up: CatchUp::default(),
        adopt: None,
    };
    assert!(matches!(
        h.hub.add_member(h.room.id.clone(), joiner).await,
        Err(HubError::InvalidRoom(_))
    ));
    assert!(!h.member("a").await.is_moderator);
}

/// "A room of an earlier version with no moderator": it runs. A message of
/// an agent to an agent waits for the human (rule 7), and after
/// `SetModerator` it goes to the moderator.
#[tokio::test]
async fn a_room_of_an_earlier_version_with_no_moderator_runs() {
    let h = Earlier::new(vec![new_agent("a"), new_agent("b")])
        .await
        .start()
        .await;
    h.all_idle().await;
    let seq = h.agent_post("a", &["b"], "please review").await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsHuman);
    assert!(h.deliveries(seq).await.is_empty());
    h.set(moderator(LEAD, "fake", "")).await.unwrap();
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    let row = h.delivery_to(seq, LEAD).await.unwrap();
    assert_eq!(
        (row.state, row.needs_routing),
        (DeliveryState::Pending, true)
    );
}

// ---------------------------------------------------------------------------
// The description of a member (issue #428)

/// `NewAgent` for `name` with the description `about`.
fn described(name: &str, about: &str) -> NewAgent {
    NewAgent {
        about: about.into(),
        ..new_agent(name)
    }
}

/// `NewModerator` `name` with the description `about`.
fn described_moderator(name: &str, provider: &str, about: &str) -> NewModerator {
    let mut spec = moderator(name, provider, "decide well");
    spec.settings.about = about.into();
    spec
}

/// Issue #428: the hub stores the description of each member that a
/// command gives: `CreateRoom` (an agent and the moderator), `AddMember`,
/// a replace (`SetModerator` on a room with a moderator) and an add of a
/// moderator (`SetModerator` on a room with none). The hub stores the
/// trimmed text (`stored_about`). A replace takes the new description, not
/// the old one.
#[tokio::test]
async fn the_hub_stores_the_description_of_each_command() {
    let h = Harness::created(
        vec![described("a", "Writes the parser.\n"), described("b", "")],
        described_moderator(LEAD, "fake", "  Decides each message."),
    )
    .await;
    assert_eq!(h.member("a").await.about, "Writes the parser.");
    assert_eq!(h.member("b").await.about, "");
    assert_eq!(h.member(LEAD).await.about, "Decides each message.");

    h.hub
        .add_member(
            h.room.id.clone(),
            NewMember {
                agent: described("c", "Reviews each change.\tDoes not write code."),
                catch_up: CatchUp::default(),
                adopt: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        h.member("c").await.about,
        "Reviews each change.\tDoes not write code."
    );

    let old = h.member(LEAD).await;
    h.set(described_moderator(
        LEAD,
        "fake-2",
        "Keeps the room on the brief.",
    ))
    .await
    .unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!(lead.id, old.id);
    assert_eq!(lead.replace_count, old.replace_count + 1);
    assert_eq!(lead.about, "Keeps the room on the brief.");
    // A replace with no description stores none: it does not keep the old one.
    h.set(described_moderator(LEAD, "fake", "")).await.unwrap();
    assert_eq!(h.member(LEAD).await.about, "");
    // The other rows keep their descriptions.
    assert_eq!(h.member("a").await.about, "Writes the parser.");
    assert_eq!(
        h.member("c").await.about,
        "Reviews each change.\tDoes not write code."
    );

    // The add of a moderator to a room of an earlier version.
    let h = Earlier::new(vec![new_agent("a"), new_agent("b")])
        .await
        .start()
        .await;
    h.all_idle().await;
    h.set(described_moderator(LEAD, "fake", "Decides each message.\n"))
        .await
        .unwrap();
    let lead = h.member(LEAD).await;
    assert!(lead.is_moderator);
    assert_eq!(lead.about, "Decides each message.");
}

// ---------------------------------------------------------------------------
// SetModerator: an add (section 13.4)

/// The add of a moderator to a room with none: the row of section 13.2, each
/// waiting message armed with a gate delivery and a deadline, the room
/// event `ModeratorSet`, the roster revision, the events, `member_added`.
#[tokio::test]
async fn set_moderator_adds_a_moderator_to_a_room_with_none() {
    let h = Earlier::new(vec![new_agent("a"), new_agent("b")])
        .await
        .start()
        .await;
    h.all_idle().await;
    let first = h.agent_post("a", &["b"], "first").await;
    let second = h.agent_post("b", &[], "second").await;
    let roster_rev = h.room_row().await.roster_rev;
    let next_seq = h.room_row().await.next_seq;

    let mut spec = moderator(LEAD, "fake", "decide well");
    spec.settings.model = Some("small".into());
    let view = h.hub.set_moderator(h.room.id.clone(), spec).await.unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!(view.id, lead.id);
    assert!(lead.is_moderator);
    assert_eq!(lead.role, MODERATOR_ROLE);
    assert_eq!(lead.provider, Some(ProviderId::from("fake")));
    assert_eq!(lead.model.as_deref(), Some("small"));
    assert_eq!(lead.prompt, "decide well");
    assert_eq!(lead.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!((lead.cwd.clone(), lead.worktree_path.clone()), (None, None));
    assert_eq!(lead.joined_seq, next_seq);
    assert_eq!(lead.replace_count, 0);
    // A decision of the owner (issue 4.1): an added moderator gets the
    // catch-up of the last messages, as a replaced one does (section 13.4).
    assert_eq!(
        lead.catch_up,
        CatchUp {
            kind: CatchUpKind::LastMessages,
            count: ai_chatrooms::model::DEFAULT_CATCH_UP_COUNT,
        }
    );
    let room = h.room_row().await;
    assert_eq!(room.roster_rev, roster_rev + 1);
    assert_eq!(lead.roster_at, room.roster_rev);
    assert_eq!(lead.seen.roster, room.roster_rev);
    for seq in [first, second] {
        assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
        let row = h.delivery_to(seq, LEAD).await.unwrap();
        assert_eq!(
            (row.state, row.needs_routing, row.attempts),
            (DeliveryState::Pending, true, 0)
        );
    }
    assert_eq!(
        h.room_events().await.last(),
        Some(&RoomEventKind::ModeratorSet {
            member: lead.id.clone(),
            replaced: false,
        })
    );
    assert_eq!(
        h.link.take(&["added", "replaced"]),
        [("added", lead.id.clone())]
    );
    let events = h.sink.take();
    assert!(event_kinds(&events).contains(&RoomEventKind::ModeratorSet {
        member: lead.id.clone(),
        replaced: false,
    }));
    for seq in [first, second] {
        assert!(events.iter().any(|event| matches!(
            event,
            UiEvent::MessageAppended(view)
                if view.seq == seq && view.routing_state == RoutingState::NeedsRouting
        )));
    }
    assert!(events.iter().any(|event| matches!(
        event,
        UiEvent::RoomChanged(summary) if summary.has_moderator && summary.waiting == 2
    )));

    // The deadline of each waiting message starts at the set.
    h.clock.advance(TIME_LIMIT);
    h.until("the time limit", || async {
        h.state(first).await == RoutingState::NeedsHuman
            && h.state(second).await == RoutingState::NeedsHuman
    })
    .await;
}

/// The add has no agent limit: a room of an earlier version with 12 agents
/// gets its moderator as the 13th. The name of a removed member is refused,
/// and `AddMember` stays refused.
#[tokio::test]
async fn set_moderator_adds_to_a_room_with_twelve_agents_and_refuses_a_removed_name() {
    let names: Vec<String> = (0..12).map(|n| format!("a{n}")).collect();
    let h = Earlier::new(names.iter().map(|name| new_agent(name)).collect())
        .await
        .start()
        .await;
    h.all_idle().await;
    // `a0` leaves, and `late` comes: 12 agents again, and a removed name.
    h.hub.remove_member(h.id("a0").await).await.unwrap();
    let joiner = NewMember {
        agent: new_agent("late"),
        catch_up: CatchUp::default(),
        adopt: None,
    };
    h.hub.add_member(h.room.id.clone(), joiner).await.unwrap();

    match h.set(moderator("a0", "fake", "")).await {
        Err(HubError::InvalidRoom(text)) => assert_eq!(
            text,
            "a removed agent of this room had the name \"a0\"; use a different name"
        ),
        other => panic!("{other:?}"),
    }
    match h.set(moderator("late", "fake", "")).await {
        Err(HubError::InvalidRoom(text)) => assert_eq!(
            text,
            "the room has a member with the name \"late\"; use a different name"
        ),
        other => panic!("{other:?}"),
    }
    assert!(h.moderators().await.is_empty());
    h.set(moderator(LEAD, "fake", "")).await.unwrap();
    let active = h
        .store
        .members(&h.room.id)
        .await
        .unwrap()
        .into_iter()
        .filter(|member| member.kind == MemberKind::Agent && member.removed_at.is_none())
        .count();
    assert_eq!(active, 13);
    let joiner = NewMember {
        agent: new_agent("more"),
        catch_up: CatchUp::default(),
        adopt: None,
    };
    assert!(matches!(
        h.hub.add_member(h.room.id.clone(), joiner).await,
        Err(HubError::InvalidRoom(_))
    ));
}

// ---------------------------------------------------------------------------
// SetModerator: a replace (sections 10.2 and 13.4)

/// The replace: the same row with the new provider and settings, no folder,
/// the preset Ask, `joined_seq`, the catch-up, `prompt_rev + 1`,
/// `replace_count + 1`, the roster revision, `ModeratorSet { replaced }`,
/// and `member_replaced` after the events. The old session is refused.
#[tokio::test]
async fn set_moderator_replaces_the_moderator() {
    let h = Harness::moderated(&["a", "b"]).await;
    h.open_session_of_lead("old-session").await;
    // A stored row of an earlier time: a folder and another preset.
    let lead_id = h.id(LEAD).await;
    h.sql(&[format!(
        "UPDATE members SET cwd = '/somewhere', permission_preset = 'full_auto' WHERE id = '{lead_id}'"
    )])
    .await;
    let old = h.member(LEAD).await;
    let roster_rev = h.room_row().await.roster_rev;
    let next_seq = h.room_row().await.next_seq;

    let mut spec = moderator(LEAD, "fake-2", "a new prompt");
    spec.settings.model = Some("fast".into());
    spec.settings.compact_threshold = Some(70);
    let view = h.hub.set_moderator(h.room.id.clone(), spec).await.unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!(view.id, old.id);
    assert_eq!(lead.id, old.id);
    assert_eq!(
        (lead.name.as_str(), lead.role.as_str()),
        (LEAD, MODERATOR_ROLE)
    );
    assert_eq!(lead.provider, Some(ProviderId::from("fake-2")));
    assert_eq!(lead.model.as_deref(), Some("fast"));
    assert_eq!(lead.prompt, "a new prompt");
    assert_eq!(lead.compact_threshold, 70);
    assert_eq!(lead.cwd, None);
    assert_eq!(lead.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(lead.joined_seq, next_seq);
    assert_eq!(
        lead.catch_up,
        CatchUp {
            kind: CatchUpKind::LastMessages,
            count: 20
        }
    );
    assert_eq!(lead.prompt_rev, old.prompt_rev + 1);
    assert_eq!(lead.replace_count, old.replace_count + 1);
    let room = h.room_row().await;
    assert_eq!(room.roster_rev, roster_rev + 1);
    assert_eq!(lead.roster_at, room.roster_rev);
    assert_eq!(
        (lead.seen.roster, lead.seen.prompt),
        (room.roster_rev, lead.prompt_rev)
    );
    assert_eq!(
        h.room_events().await.last(),
        Some(&RoomEventKind::ModeratorSet {
            member: lead.id.clone(),
            replaced: true,
        })
    );
    // The events, then the signal.
    assert!(
        h.sink
            .take()
            .iter()
            .any(|event| matches!(event, UiEvent::MemberChanged(view) if view.id == lead.id))
    );
    assert_eq!(
        h.link.take(&["added", "replaced"]),
        [("replaced", lead.id.clone())]
    );

    // The old session decides nothing and sends nothing; its claim takes
    // nothing.
    let seq = h.agent_post("a", &["b"], "check this").await;
    let origin = PostOrigin::Member(lead.id.clone());
    assert!(matches!(
        h.hub.post(origin.clone(), draft(&["a"], "hello")).await,
        Err(HubError::SessionReplaced)
    ));
    assert!(matches!(
        h.hub
            .decide(origin, h.room.id.clone(), seq, DecisionDraft::Allow)
            .await,
        Err(HubError::SessionReplaced)
    ));
    assert!(matches!(h.claim(LEAD, "in-1").await, Claim::Nothing));

    // The last replace wins.
    h.set(moderator(LEAD, "fake", "third")).await.unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!(lead.replace_count, old.replace_count + 2);
    assert_eq!(lead.prompt, "third");
    assert_eq!(h.moderators().await.len(), 1);
}

/// The gate delivery of each undecided message at a replace, in each of its
/// five states: none, `pending` (re-flagged), `done` and `failed` go to
/// `pending` as new; `in_turn` does not change in the transaction, and
/// returns as new through the finish of the old turn. A `needs_human`
/// message goes to the moderator again.
#[tokio::test]
async fn a_replace_resets_the_gate_delivery_in_each_of_its_five_states() {
    let h = Harness::moderated(&["a", "b"]).await;
    h.open_session_of_lead("old-session").await;
    let seqs = [
        h.agent_post("a", &["b"], "none").await,
        h.agent_post("a", &["b"], "pending").await,
        h.agent_post("a", &["b"], "done").await,
        h.agent_post("a", &["b"], "failed").await,
        h.agent_post("a", &["b"], "in turn").await,
    ];
    // The old turn holds each of them.
    let Claim::Batch(batch) = h.claim(LEAD, "old").await else {
        panic!("no batch");
    };
    assert_eq!(batch.items.len(), 5);
    let lead = h.id(LEAD).await;
    let room = &h.room.id;
    h.sql(&[
        format!(
            "DELETE FROM deliveries WHERE room_id = '{room}' AND seq = {} AND recipient = '{lead}'",
            seqs[0]
        ),
        format!(
            "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{room}' AND seq = {}",
            seqs[0]
        ),
    ])
    .await;
    h.set_delivery(
        seqs[1],
        LEAD,
        "state = 'pending', reflagged = 1, attempts = 1, input_id = NULL",
    )
    .await;
    h.set_delivery(seqs[2], LEAD, "state = 'done', attempts = 1")
        .await;
    h.set_delivery(seqs[3], LEAD, "state = 'failed', attempts = 3")
        .await;
    h.sql(&[format!(
        "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{room}' AND seq = {}",
        seqs[3]
    )])
    .await;

    h.set(moderator(LEAD, "fake-2", "")).await.unwrap();
    for seq in &seqs[..4] {
        assert_eq!(h.state(*seq).await, RoutingState::NeedsRouting, "{seq}");
        let row = h.delivery_to(*seq, LEAD).await.unwrap();
        assert_eq!(
            (
                row.state,
                row.needs_routing,
                row.reflagged,
                row.attempts,
                row.input_id
            ),
            (DeliveryState::Pending, true, false, 0, None),
            "{seq}"
        );
    }
    let in_turn = h.delivery_to(seqs[4], LEAD).await.unwrap();
    assert_eq!(in_turn.state, DeliveryState::InTurn);
    assert_eq!(in_turn.input_id, Some(InputId::from("old")));

    // The finish of the old turn (issue 2.1, section 10.2): the session was
    // replaced, so the row returns as new.
    h.hub
        .finish_inputs(
            lead.clone(),
            vec![InputId::from("old")],
            None,
            InputOutcome::Done,
        )
        .await
        .unwrap();
    let row = h.delivery_to(seqs[4], LEAD).await.unwrap();
    assert_eq!(
        (row.state, row.reflagged, row.attempts),
        (DeliveryState::Pending, false, 0)
    );
    assert_eq!(h.state(seqs[4]).await, RoutingState::NeedsRouting);
}

/// `SetModerator` refuses a wrong name at a replace, a closed room, and an
/// unknown room. Each refusal writes nothing.
#[tokio::test]
async fn set_moderator_refuses_a_wrong_name_and_a_closed_room() {
    let h = Harness::moderated(&["a"]).await;
    let before = snapshot(&h.store, &h.room).await;
    match h.set(moderator("other", "fake", "")).await {
        Err(HubError::InvalidRoom(text)) => assert_eq!(
            text,
            "the moderator of the room is \"lead\"; a replace keeps its name"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(snapshot(&h.store, &h.room).await, before);
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    let before = snapshot(&h.store, &h.room).await;
    assert!(matches!(
        h.set(moderator(LEAD, "fake", "")).await,
        Err(HubError::InvalidRoomState {
            state: RoomState::Closed
        })
    ));
    assert_eq!(snapshot(&h.store, &h.room).await, before);
    assert!(matches!(
        h.hub
            .set_moderator("nowhere".into(), moderator(LEAD, "fake", ""))
            .await,
        Err(HubError::RoomNotFound(_))
    ));
    assert!(h.link.take(&["added", "replaced"]).is_empty());
}

// ---------------------------------------------------------------------------
// One transaction: a fault at each write of `set_moderator` leaves nothing

/// The fault triggers of this file. Each one fails one write while its name
/// is in the table `test_fault`.
fn fault_triggers() -> Vec<String> {
    let trigger = |name: &str, on: &str| {
        format!(
            "CREATE TRIGGER test_fault_{name} BEFORE {on} \
             WHEN EXISTS (SELECT 1 FROM test_fault WHERE name = '{name}') \
             BEGIN SELECT RAISE(ABORT, 'test fault: {name}'); END"
        )
    };
    vec![
        "CREATE TABLE test_fault (name TEXT PRIMARY KEY)".to_owned(),
        trigger("roster", "UPDATE OF roster_rev ON rooms"),
        trigger("member_insert", "INSERT ON members"),
        trigger("member_update", "UPDATE OF provider ON members"),
        trigger("state", "UPDATE OF routing_state ON messages"),
        trigger("delivery_insert", "INSERT ON deliveries"),
        trigger("delivery_update", "UPDATE OF state ON deliveries"),
        trigger("delivery_mark", "UPDATE OF needs_routing ON deliveries"),
        trigger("event", "INSERT ON room_events"),
        // Only the step of section 13.8: a message that becomes a normal
        // message (review of PR #413, P2-5).
        "CREATE TRIGGER test_fault_convert BEFORE UPDATE OF routing_state ON messages \
         WHEN NEW.routing_state IN ('addressed', 'stored_only') \
           AND EXISTS (SELECT 1 FROM test_fault WHERE name = 'convert') \
         BEGIN SELECT RAISE(ABORT, 'test fault: convert'); END"
            .to_owned(),
    ]
}

#[tokio::test]
async fn a_fault_at_each_write_of_set_moderator_leaves_nothing() {
    // The add: a room with no moderator and a message that waits for the
    // human.
    let h = Earlier::new(vec![new_agent("a"), new_agent("b")])
        .await
        .start()
        .await;
    h.all_idle().await;
    h.agent_post("a", &["b"], "waits").await;
    h.sql(&fault_triggers()).await;
    let before = snapshot(&h.store, &h.room).await;
    for name in [
        "roster",
        "member_insert",
        "state",
        "delivery_insert",
        "event",
    ] {
        h.fault(name).await;
        let result = h.set(moderator(LEAD, "fake", "")).await;
        assert!(
            matches!(result, Err(HubError::Store(_))),
            "{name}: {result:?}"
        );
        assert_eq!(snapshot(&h.store, &h.room).await, before, "{name}");
        h.no_fault().await;
    }
    assert!(h.link.take(&["added"]).is_empty());
    h.set(moderator(LEAD, "fake", "")).await.unwrap();

    // The replace: a message in `needs_human` and one with a `pending` gate
    // delivery.
    let h = Harness::moderated(&["a", "b"]).await;
    let escalated = h.agent_post("a", &["b"], "first").await;
    h.clock.advance(TIME_LIMIT);
    h.until("the time limit", || async {
        h.state(escalated).await == RoutingState::NeedsHuman
    })
    .await;
    h.agent_post("b", &["a"], "second").await;
    h.set_delivery(escalated, LEAD, "state = 'done'").await;
    h.sql(&fault_triggers()).await;
    let before = snapshot(&h.store, &h.room).await;
    for name in [
        "roster",
        "member_update",
        "state",
        "delivery_insert",
        "delivery_update",
        "event",
    ] {
        h.fault(name).await;
        let result = h.set(moderator(LEAD, "fake-2", "")).await;
        assert!(
            matches!(result, Err(HubError::Store(_))),
            "{name}: {result:?}"
        );
        assert_eq!(snapshot(&h.store, &h.room).await, before, "{name}");
        h.no_fault().await;
    }
    assert!(h.link.take(&["replaced"]).is_empty());
    h.set(moderator(LEAD, "fake-2", "")).await.unwrap();
    assert_eq!(h.member(LEAD).await.replace_count, 1);
}

// ---------------------------------------------------------------------------
// A moderator of an earlier version (section 13.6)

/// A room of M4 with a marked agent that has a worktree, an "Always allow"
/// rule, and a message of an agent that waits for it.
async fn earlier_with_moderator() -> (Earlier, Seq, std::path::PathBuf) {
    let mut lead = new_agent(LEAD);
    lead.is_moderator = true;
    lead.worktree = true;
    lead.prompt = "route the work".into();
    lead.model = Some("big".into());
    let mut h = Earlier::new(vec![lead, new_agent("a"), new_agent("b")]).await;
    let row = h.member(LEAD).await;
    assert!(row.cwd.is_some() && row.worktree_path.is_some() && row.branch.is_some());
    // The worktree folder with work in it.
    let worktree = std::path::PathBuf::from(row.worktree_path.clone().unwrap());
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("work.txt"), "not committed").unwrap();
    // An "Always allow" rule of the member.
    let supervisor = h.store.supervisor();
    let approval = supervisor
        .open_approval(&NewApproval {
            member_id: row.id.clone(),
            room_id: h.room.id.clone(),
            turn_id: None,
            permission_id: PermissionId::from("p1"),
            tool: "Bash".into(),
            input_json: "{}".into(),
            match_key: "Bash:ls".into(),
            note: None,
            shell_line: None,
            unsandboxed: false,
        })
        .await
        .unwrap();
    supervisor
        .answer_approval(
            &approval.id,
            ApprovalState::Allowed,
            Some(&NewRule::Exact),
            None,
        )
        .await
        .unwrap();
    // The M2 rule 4: a message of an agent to nobody waits for the moderator.
    let seq = h.agent_post("a", &[], "who takes this").await;
    assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
    (h, seq, worktree)
}

#[tokio::test]
async fn the_moderator_of_an_earlier_version_is_replaced_at_the_first_start() {
    let (h, seq, worktree) = earlier_with_moderator().await;
    let old = h.member(LEAD).await;
    let rules = h.store.approval_rules(&old.id).await.unwrap();
    assert_eq!(rules.len(), 1);

    let mut h = h.start().await;
    let lead = h.member(LEAD).await;
    assert_eq!(lead.id, old.id);
    assert_eq!(
        (
            &lead.name,
            &lead.role,
            &lead.provider,
            &lead.model,
            &lead.prompt
        ),
        (&old.name, &old.role, &old.provider, &old.model, &old.prompt)
    );
    assert_eq!(
        (lead.context_policy, lead.compact_threshold),
        (old.context_policy, old.compact_threshold)
    );
    assert_eq!(lead.cwd, None);
    assert_eq!(lead.permission_preset, Some(PermissionPreset::Ask));
    assert_eq!(lead.replace_count, 1);
    assert_eq!(lead.catch_up.kind, CatchUpKind::LastMessages);
    assert_eq!(
        (&lead.worktree_path, &lead.branch),
        (&old.worktree_path, &old.branch)
    );
    assert_eq!(
        h.room_events().await.last(),
        Some(&RoomEventKind::EarlierModeratorReplaced {
            member: old.id.clone(),
            worktree_path: old.worktree_path.clone(),
            branch: old.branch.clone(),
        })
    );
    // No signal: no actor runs at the start of the hub.
    assert!(h.link.take(&["added", "replaced"]).is_empty());
    // The waiting message goes to the moderator as new.
    let row = h.delivery_to(seq, LEAD).await.unwrap();
    assert_eq!(
        (row.state, row.needs_routing, row.attempts),
        (DeliveryState::Pending, true, 0)
    );
    // The worktree folder and the rules are not touched.
    assert_eq!(
        std::fs::read_to_string(worktree.join("work.txt")).unwrap(),
        "not committed"
    );
    assert_eq!(h.store.approval_rules(&old.id).await.unwrap(), rules);

    // No second replace at the next start.
    let events = h.room_events().await.len();
    h.restart().await;
    assert_eq!(h.member(LEAD).await.replace_count, 1);
    assert_eq!(h.room_events().await.len(), events);
}

#[tokio::test]
async fn the_moderator_of_an_earlier_version_is_replaced_at_a_reopen() {
    let (mut h, _seq, _worktree) = earlier_with_moderator().await;
    h.close().await;
    // A closed room is not upgraded at the start.
    let h = h.start().await;
    let old = h.member(LEAD).await;
    assert!(old.cwd.is_some());
    assert_eq!(old.replace_count, 0);
    h.link.take(&[]);
    h.sink.take();

    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!((lead.cwd.clone(), lead.replace_count), (None, 1));
    assert!(
        h.room_events()
            .await
            .contains(&RoomEventKind::EarlierModeratorReplaced {
                member: old.id.clone(),
                worktree_path: old.worktree_path.clone(),
                branch: old.branch.clone(),
            })
    );
    // The reopen starts the members after the upgrade, with no
    // `member_replaced`; the event of the moderator has the new row.
    let signals = h.link.take(&["added", "replaced"]);
    assert!(signals.contains(&("added", lead.id.clone())));
    assert!(!signals.iter().any(|(kind, _)| *kind == "replaced"));
    let last_view = h
        .sink
        .take()
        .into_iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == lead.id => Some(view),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(last_view.permission_preset, Some(PermissionPreset::Ask));
}

// ---------------------------------------------------------------------------
// An undecided message of the human of an earlier version (section 13.8)

/// Five messages of the human of M4 with no recipient (the M2 rule 4): the
/// delivery to the moderator in each of its four states, and one with no
/// delivery. Returns their seqs in that order.
async fn human_messages_of_an_earlier_version(h: &mut Earlier) -> [Seq; 5] {
    let mut seqs = [0; 5];
    for (n, seq) in seqs.iter_mut().enumerate() {
        *seq = h.human_post(&[], &format!("task {n}")).await;
        assert_eq!(h.state(*seq).await, RoutingState::NeedsRouting);
    }
    h.set_delivery(seqs[1], LEAD, "state = 'in_turn', input_id = 'old'")
        .await;
    h.set_delivery(seqs[2], LEAD, "state = 'done', reflagged = 1")
        .await;
    h.set_delivery(seqs[3], LEAD, "state = 'failed', attempts = 3")
        .await;
    h.sql(&[
        format!(
            "DELETE FROM deliveries WHERE room_id = '{}' AND seq = {}",
            h.room.id, seqs[4]
        ),
        format!(
            "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{}' AND seq IN ({}, {})",
            h.room.id, seqs[3], seqs[4]
        ),
    ])
    .await;
    seqs
}

#[tokio::test]
async fn an_undecided_message_of_the_human_of_an_earlier_version_becomes_a_normal_message() {
    let (mut h, agent_seq, _worktree) = earlier_with_moderator().await;
    let seqs = human_messages_of_an_earlier_version(&mut h).await;
    let lead = h.id(LEAD).await;
    async fn count_rows(h: &impl Rows, seqs: [Seq; 5]) -> usize {
        let mut count = 0;
        for seq in seqs {
            count += h.deliveries(seq).await.len();
        }
        count
    }
    let rows = count_rows(&h, seqs).await;

    // A start with no `recover`, so that the `in_turn` row stays.
    let mut h = h.start_with_no_recover().await;

    let states = [
        DeliveryState::Pending,
        DeliveryState::InTurn,
        DeliveryState::Done,
        DeliveryState::Failed,
    ];
    for (seq, state) in seqs.iter().zip(states) {
        assert_eq!(h.state(*seq).await, RoutingState::Addressed, "{seq}");
        let row = h.delivery_to(*seq, LEAD).await.unwrap();
        assert_eq!(
            (row.state, row.needs_routing, row.reflagged),
            (state, false, false),
            "{seq}"
        );
    }
    assert_eq!(h.state(seqs[4]).await, RoutingState::StoredOnly);
    // No new delivery: also the replace of section 13.6 (in the same start)
    // made no gate delivery for them.
    assert_eq!(count_rows(&h, seqs).await, rows);
    assert_eq!(h.member(LEAD).await.replace_count, 1);
    let row = h.delivery_to(agent_seq, LEAD).await.unwrap();
    assert!(row.needs_routing);

    // Nobody can decide them.
    for seq in seqs {
        for origin in [PostOrigin::Member(lead.clone()), h.human()] {
            let result = h
                .hub
                .decide(origin, h.room.id.clone(), seq, DecisionDraft::Allow)
                .await;
            assert!(
                matches!(result, Err(HubError::NotUndecided { seq: of, .. }) if of == seq),
                "{result:?}"
            );
        }
    }
    // A second start finds nothing.
    let before = snapshot(&h.store, &h.room).await;
    let writer = h.stop().await;
    h.spawn_with(writer);
    h.hub.ready().await.unwrap();
    assert_eq!(snapshot(&h.store, &h.room).await, before);
}

/// A failed step of section 13.8 at the start keeps the gate closed to a
/// message of the human: the replace of section 13.6 does not run, the
/// claim of the moderator fails while the fault holds, and the next claim
/// converts the message first, so the moderator gets it as a normal message.
/// No message of the human stays as a gate item or in `needs_human`.
#[tokio::test]
async fn a_failed_upgrade_keeps_the_gate_closed_to_a_message_of_the_human() {
    let (mut h, _agent_seq, _worktree) = earlier_with_moderator().await;
    let waiting = h.human_post(&[], "a task").await;
    let escalated = h.human_post(&[], "an old task").await;
    h.sql(&[format!(
        "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{}' AND seq = {escalated}",
        h.room.id
    )])
    .await;
    h.sql(&fault_triggers()).await;
    h.fault("delivery_mark").await;
    let mut h = h.start().await;
    // The upgrade failed: no replace, and the messages are as they were.
    assert_eq!(h.member(LEAD).await.replace_count, 0);
    assert_eq!(h.state(waiting).await, RoutingState::NeedsRouting);
    h.all_idle().await;
    // The claim of the moderator does the step first: with the fault it
    // fails and claims nothing.
    let lead = h.id(LEAD).await;
    let claim = h
        .hub
        .claim_deliveries(lead.clone(), InputId::from("in-1"))
        .await;
    assert!(claim.is_err(), "{claim:?}");
    assert_eq!(
        h.delivery_to(waiting, LEAD).await.unwrap().state,
        DeliveryState::Pending
    );
    h.no_fault().await;
    let Claim::Batch(batch) = h.claim(LEAD, "in-2").await else {
        panic!("no batch");
    };
    let item = batch.items.iter().find(|item| item.seq == waiting).unwrap();
    assert_eq!(item.routing, ItemRouting::Plain);
    assert!(
        !batch
            .items
            .iter()
            .any(|item| item.from_kind == MemberKind::Human
                && matches!(item.routing, ItemRouting::Waits { .. }))
    );
    for seq in [waiting, escalated] {
        assert!(
            matches!(
                h.state(seq).await,
                RoutingState::Addressed | RoutingState::StoredOnly
            ),
            "{seq}"
        );
        assert!(
            h.deliveries(seq)
                .await
                .iter()
                .all(|row| !row.needs_routing && !row.reflagged)
        );
    }
    // The next start does the replace of section 13.6.
    h.restart().await;
    assert_eq!(h.member(LEAD).await.replace_count, 1);
}

// ---------------------------------------------------------------------------
// The edit rules of the moderator (section 13.7)

#[tokio::test]
async fn the_edit_rules_of_the_moderator() {
    let h = Harness::moderated(&["a"]).await;
    let lead = h.member(LEAD).await;
    let stored = lead.agent_settings();
    for (settings, text) in [
        (
            AgentSettings {
                role: "reviewer".into(),
                ..stored.clone()
            },
            "the role of the moderator does not change",
        ),
        (
            AgentSettings {
                permission_preset: PermissionPreset::FullAuto,
                ..stored.clone()
            },
            "the preset of the moderator is always Ask",
        ),
    ] {
        match h
            .hub
            .edit_member(lead.id.clone(), settings, lead.launch_preset())
            .await
        {
            Err(HubError::InvalidArguments(got)) => assert_eq!(got, text),
            other => panic!("{other:?}"),
        }
    }
    let edited = AgentSettings {
        model: Some("fast".into()),
        prompt: "a shorter prompt".into(),
        compact_threshold: 60,
        ..stored
    };
    h.hub
        .edit_member(lead.id.clone(), edited.clone(), lead.launch_preset())
        .await
        .unwrap();
    let row = h.member(LEAD).await;
    assert_eq!(row.agent_settings(), edited);
    assert!(row.is_moderator);
    assert_eq!(row.replace_count, 0);
}

// ---------------------------------------------------------------------------
// The prompt limit of a room (section 12.2)

fn too_large(result: Result<impl std::fmt::Debug, HubError>) {
    match result {
        Err(HubError::RosterTooLarge { bytes, limit }) => {
            assert_eq!(
                (bytes, limit),
                (MAX_ROSTER_PROMPT_BYTES + 1, MAX_ROSTER_PROMPT_BYTES)
            );
        }
        other => panic!("{other:?}"),
    }
}

/// The limit at each command, at the limit and one byte over: `CreateRoom`,
/// `AddMember`, `EditMember` and `SetModerator`.
#[tokio::test]
async fn the_prompt_limit_at_each_command() {
    let h = Harness::moderated(&["a"]).await;
    // CreateRoom: two agents of 32 KiB and a moderator with 0 or 1 byte.
    let mut big = new_agent("x");
    big.prompt = "p".repeat(PROMPT);
    let mut big2 = new_agent("y");
    big2.prompt = "p".repeat(PROMPT);
    let mut over = spec(
        h.dir.path(),
        vec![big.clone(), big2.clone()],
        Some(moderator("m", "fake", "p")),
    );
    over.name = "over".into();
    too_large(h.hub.create_room(over).await);
    let mut at = spec(
        h.dir.path(),
        vec![big, big2],
        Some(moderator("m", "fake", "")),
    );
    at.name = "at".into();
    h.hub.create_room(at).await.unwrap();

    // The room: `a` with 32 KiB, `lead` with "keep order" (10 bytes).
    let a = h.member("a").await;
    let to_a = AgentSettings {
        prompt: "p".repeat(PROMPT),
        ..a.agent_settings()
    };
    h.hub
        .edit_member(a.id.clone(), to_a, a.launch_preset())
        .await
        .unwrap();
    let used = PROMPT + "keep order".len();
    let free = MAX_ROSTER_PROMPT_BYTES - used;

    // AddMember.
    let joiner = |prompt: String, name: &str| NewMember {
        agent: NewAgent {
            prompt,
            ..new_agent(name)
        },
        catch_up: CatchUp::default(),
        adopt: None,
    };
    too_large(
        h.hub
            .add_member(h.room.id.clone(), joiner("p".repeat(free + 1), "b"))
            .await,
    );
    h.hub
        .add_member(h.room.id.clone(), joiner("p".repeat(free - 10), "b"))
        .await
        .unwrap();
    // Now 10 bytes are free.

    // EditMember: the prompt of `b` grows by 10, then by 11.
    let b = h.member("b").await;
    let grow = |by: usize| AgentSettings {
        prompt: "p".repeat(free - 10 + by),
        ..b.agent_settings()
    };
    too_large(
        h.hub
            .edit_member(b.id.clone(), grow(11), b.launch_preset())
            .await,
    );
    h.hub
        .edit_member(b.id.clone(), grow(10), b.launch_preset())
        .await
        .unwrap();
    // The room is at the limit. SetModerator: the old prompt of the
    // moderator does not count.
    too_large(h.set(moderator(LEAD, "fake", "keep order!")).await);
    h.set(moderator(LEAD, "fake", "keep ORDER")).await.unwrap();

    // A room over the limit takes an edit that does not make it larger.
    let lead = h.id(LEAD).await;
    h.sql(&[format!(
        "UPDATE members SET prompt = 'keep order, and more' WHERE id = '{lead}'"
    )])
    .await;
    let b = h.member("b").await;
    let shorter = AgentSettings {
        prompt: "p".repeat(free - 1),
        ..b.agent_settings()
    };
    h.hub
        .edit_member(b.id.clone(), shorter, b.launch_preset())
        .await
        .unwrap();
    let a = h.member("a").await;
    let other_model = AgentSettings {
        model: Some("fast".into()),
        ..a.agent_settings()
    };
    h.hub
        .edit_member(a.id.clone(), other_model, a.launch_preset())
        .await
        .unwrap();
}

/// One transaction for each step of the upgrade: a fault at each write of
/// the step of section 13.8, and at each write of the replace of section
/// 13.6, leaves each row as it was, and the next start does the step.
#[tokio::test]
async fn a_fault_at_each_write_of_the_upgrade_leaves_nothing() {
    // A start with no `recover`, so that only the upgrade writes rows.
    async fn start(h: &mut Harness) {
        let writer = h.stop().await;
        h.spawn_with(writer);
        h.hub.ready().await.unwrap();
    }
    // The rows that the upgrade can write: each row of [`snapshot`] with no
    // `seen` of a member. A start also writes `seen` outside the upgrade,
    // so the baseline comes from the rows before the first start (review of
    // PR #419, P3-4): a write of the upgrade before its fault point fails
    // the test.
    async fn upgrade_rows(store: &Store, room: &Room) -> String {
        let mut members = store.members(&room.id).await.unwrap();
        for member in &mut members {
            member.seen = Default::default();
        }
        let rest = snapshot(store, room).await;
        let rest: Vec<&str> = rest.lines().collect();
        format!("{}\n{members:?}\n{}", rest[0], rest[2..].join("\n"))
    }

    // Section 13.8: messages of the human, and no moderator of an earlier
    // version to replace.
    let mut lead = new_agent(LEAD);
    lead.is_moderator = true;
    let mut h = Earlier::new(vec![new_agent("a"), lead]).await;
    let lead_id = h.id(LEAD).await;
    h.sql(&[format!(
        "UPDATE members SET cwd = NULL WHERE id = '{lead_id}'"
    )])
    .await;
    let waiting = h.human_post(&[], "a task").await;
    let escalated = h.human_post(&[], "an old task").await;
    h.sql(&[format!(
        "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{}' AND seq = {escalated}",
        h.room.id
    )])
    .await;
    h.sql(&fault_triggers()).await;
    let before = upgrade_rows(&h.store, &h.room).await;
    h.fault("delivery_mark").await;
    let mut h = h.start_with_no_recover().await;
    assert_eq!(
        upgrade_rows(&h.store, &h.room).await,
        before,
        "the first start"
    );
    h.no_fault().await;
    for name in ["delivery_mark", "state"] {
        h.fault(name).await;
        start(&mut h).await;
        assert_eq!(upgrade_rows(&h.store, &h.room).await, before, "{name}");
        h.no_fault().await;
    }
    start(&mut h).await;
    assert_eq!(h.state(waiting).await, RoutingState::Addressed);
    assert_eq!(h.state(escalated).await, RoutingState::Addressed);

    // Section 13.6: a moderator of an earlier version with a message in
    // `needs_human` and one with a `pending` gate delivery.
    let (mut h, seq, _worktree) = earlier_with_moderator().await;
    let escalated = h.agent_post("b", &[], "an old question").await;
    h.sql(&[format!(
        "UPDATE messages SET routing_state = 'needs_human' WHERE room_id = '{}' AND seq = {escalated}",
        h.room.id
    )])
    .await;
    h.set_delivery(escalated, LEAD, "state = 'done'").await;
    h.sql(&fault_triggers()).await;
    let before = upgrade_rows(&h.store, &h.room).await;
    h.fault("roster").await;
    let mut h = h.start_with_no_recover().await;
    assert_eq!(
        upgrade_rows(&h.store, &h.room).await,
        before,
        "the first start"
    );
    h.no_fault().await;
    for name in [
        "roster",
        "member_update",
        "state",
        "delivery_insert",
        "delivery_update",
        "event",
    ] {
        h.fault(name).await;
        start(&mut h).await;
        assert_eq!(upgrade_rows(&h.store, &h.room).await, before, "{name}");
        h.no_fault().await;
    }
    start(&mut h).await;
    assert_eq!(h.member(LEAD).await.replace_count, 1);
    for seq in [seq, escalated] {
        assert_eq!(h.state(seq).await, RoutingState::NeedsRouting);
        assert_eq!(
            h.delivery_to(seq, LEAD).await.unwrap().state,
            DeliveryState::Pending
        );
    }
}

// ---------------------------------------------------------------------------
// The review of PR #413

/// Sets the routing state of these messages by SQL: a row of an earlier
/// version, or a failed upgrade.
async fn set_state(h: &impl Rows, seqs: &[Seq], state: &str) {
    let list: Vec<String> = seqs.iter().map(ToString::to_string).collect();
    h.sql(&[format!(
        "UPDATE messages SET routing_state = '{state}' WHERE room_id = '{}' AND seq IN ({})",
        h.room().id,
        list.join(", ")
    )])
    .await;
}

/// P2-5 (M09a): a failed step of section 13.8 stops the replace of section
/// 13.6, at the start and at `UpgradeRoomOf`. The fault fails only the
/// conversion. When the fault goes, `UpgradeRoomOf` (the Retry of the actor
/// of the moderator) does both steps.
#[tokio::test]
async fn a_failed_step_of_section_13_8_stops_the_replace() {
    let (mut h, _agent_seq, _worktree) = earlier_with_moderator().await;
    let human = h.human_post(&[], "a task").await;
    assert_eq!(h.state(human).await, RoutingState::NeedsRouting);
    h.sql(&fault_triggers()).await;
    h.fault("convert").await;
    let h = h.start().await;
    let lead = h.member(LEAD).await;
    assert_eq!((lead.replace_count, lead.cwd.is_some()), (0, true));
    assert!(
        !h.room_events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::EarlierModeratorReplaced { .. }))
    );
    assert_eq!(h.state(human).await, RoutingState::NeedsRouting);

    let result = h.hub.upgrade_room_of(lead.id.clone()).await;
    assert!(result.is_err(), "{result:?}");
    assert_eq!(h.member(LEAD).await.replace_count, 0);

    h.no_fault().await;
    h.hub.upgrade_room_of(lead.id.clone()).await.unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!((lead.replace_count, lead.cwd.is_some()), (1, false));
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    // A second call does nothing.
    let before = snapshot(&h.store, &h.room).await;
    h.hub.upgrade_room_of(lead.id.clone()).await.unwrap();
    assert_eq!(snapshot(&h.store, &h.room).await, before);
}

/// P2-5 (M15): the store never gives a message of the human a gate
/// delivery. `SetModerator` of the hub runs the step of section 13.8 first,
/// so this test calls `HubWriter::set_moderator` itself: the store is the
/// only guard here.
#[tokio::test]
async fn set_moderator_never_gives_a_message_of_the_human_a_gate_delivery() {
    let mut h = Earlier::new(vec![new_agent("a"), new_agent("b")]).await;
    let human = h.human_post(&["a"], "a task").await;
    let agent = h.agent_post("a", &["b"], "a question").await;
    set_state(&h, &[human, agent], "needs_routing").await;
    // The row of an added moderator: the store sets Ask and no folder.
    let lead = Member {
        id: MemberId::new_v7(),
        name: LEAD.into(),
        role: MODERATOR_ROLE.into(),
        is_moderator: true,
        ..h.member("a").await
    };
    let event = RoomEventKind::ModeratorSet {
        member: lead.id.clone(),
        replaced: false,
    };
    let room = h.room.id.clone();
    h.writer
        .set_moderator(&room, &lead, false, &event)
        .await
        .unwrap();
    assert!(h.delivery_to(human, LEAD).await.is_none());
    assert_eq!(h.state(human).await, RoutingState::NeedsRouting);
    let row = h.delivery_to(agent, LEAD).await.unwrap();
    assert_eq!(
        (row.state, row.needs_routing),
        (DeliveryState::Pending, true)
    );
}

/// P3-1 (M21): `SetModerator` works in a paused room (section 13.4).
#[tokio::test]
async fn set_moderator_replaces_the_moderator_of_a_paused_room() {
    let h = Harness::moderated(&["a"]).await;
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    h.set(moderator(LEAD, "fake", "new order")).await.unwrap();
    let lead = h.member(LEAD).await;
    assert_eq!((lead.replace_count, lead.prompt.as_str()), (1, "new order"));
    assert_eq!(h.room_row().await.state, RoomState::Paused);
}

/// P3-2 (M22): `SetModerator` converts an undecided
/// message of the human first (section 13.8).
#[tokio::test]
async fn set_moderator_converts_a_message_of_the_human_first() {
    let h = Harness::moderated(&["a"]).await;
    let human = h.human_post(&["a"], "a task").await;
    set_state(&h, &[human], "needs_routing").await;
    h.set(moderator(LEAD, "fake", "new order")).await.unwrap();
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    assert!(h.delivery_to(human, LEAD).await.is_none());
    assert!(
        h.deliveries(human)
            .await
            .iter()
            .all(|row| !row.needs_routing && !row.reflagged)
    );
}

/// P3-2 (M23): the store refuses `set_moderator` in a closed room, and
/// writes nothing.
#[tokio::test]
async fn the_store_refuses_set_moderator_in_a_closed_room() {
    let mut h = Harness::moderated(&["a"]).await;
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    let lead = h.member(LEAD).await;
    let before = snapshot(&h.store, &h.room).await;
    let mut writer = h.stop().await;
    let event = RoomEventKind::ModeratorSet {
        member: lead.id.clone(),
        replaced: true,
    };
    let result = writer.set_moderator(&h.room.id, &lead, true, &event).await;
    assert!(
        matches!(result, Err(ai_chatrooms::store::StoreError::Conflict(_))),
        "{result:?}"
    );
    assert_eq!(snapshot(&h.store, &h.room).await, before);
    h.spawn_with(writer);
}

/// P3-2 (M20): the start does not upgrade a closed room. Its message of the
/// human stays as it is until the Reopen.
#[tokio::test]
async fn the_start_does_not_upgrade_a_closed_room() {
    let (mut h, _agent_seq, _worktree) = earlier_with_moderator().await;
    let human = h.human_post(&[], "a task").await;
    h.close().await;
    let h = h.start().await;
    assert_eq!(h.state(human).await, RoutingState::NeedsRouting);
    assert_eq!(h.member(LEAD).await.replace_count, 0);
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    assert_eq!(h.member(LEAD).await.replace_count, 1);
}

/// P2-2: a Reopen that upgrades a room reports the counts after the
/// upgrade. The reply and each `room://changed` of the Reopen show no
/// count that the store does not hold, so the UI and the notifier see no
/// false "waits for you". The member events and `seen` carry the rows
/// after the upgrade.
#[tokio::test]
async fn a_reopen_reports_the_counts_after_the_upgrade() {
    let (mut h, agent_seq, _worktree) = earlier_with_moderator().await;
    let human = h.human_post(&[], "an old task").await;
    set_state(&h, &[agent_seq, human], "needs_human").await;
    h.close().await;
    let h = h.start().await;
    assert_eq!(h.store.needs_human_count(&h.room.id).await.unwrap(), 2);
    h.sink.take();

    let summary = h
        .hub
        .set_room_state(h.room.id.clone(), RoomAction::Reopen)
        .await
        .unwrap();
    // The agent message waits for the new moderator; the message of the
    // human is a normal message.
    assert_eq!(h.state(agent_seq).await, RoutingState::NeedsRouting);
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    let stored = h.store.needs_human_count(&h.room.id).await.unwrap();
    assert_eq!(stored, 0);
    assert_eq!(summary.needs_routing, stored);
    let events = h.sink.take();
    let counts: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            UiEvent::RoomChanged(room) if room.id == h.room.id => Some(room.needs_routing),
            _ => None,
        })
        .collect();
    assert!(!counts.is_empty());
    assert!(counts.iter().all(|count| *count == stored), "{counts:?}");
    // The last view of the moderator has the pending count of the store.
    let lead = h.member(LEAD).await;
    let view = events
        .iter()
        .filter_map(|event| match event {
            UiEvent::MemberChanged(view) if view.id == lead.id => Some(view),
            _ => None,
        })
        .next_back()
        .unwrap();
    // The gate delivery of the agent message and the plain delivery of the
    // converted message of the human.
    let mut pending = 0;
    for seq in [agent_seq, human] {
        pending += h
            .deliveries(seq)
            .await
            .iter()
            .filter(|row| row.recipient == lead.id && row.state == DeliveryState::Pending)
            .count();
    }
    assert_eq!(pending, 2);
    assert_eq!(view.pending_deliveries, 2);
    assert_eq!(view.permission_preset, Some(PermissionPreset::Ask));
    // `seen` has the revisions of the room after the upgrade.
    assert_eq!(lead.seen.roster, h.room_row().await.roster_rev);
    assert_eq!(lead.seen.prompt, lead.prompt_rev);
}

/// P2-4 (c): the time limit never sends a message of a sender that is not
/// an agent to "waits for you". After a failed upgrade, the message of the
/// human of an earlier version becomes a normal message at its time limit,
/// with its event, and no `RoutingEscalated`. The agent message escalates.
#[tokio::test]
async fn the_time_limit_never_sends_a_message_of_the_human_to_the_human() {
    let (mut h, agent_seq, _worktree) = earlier_with_moderator().await;
    let human = h.human_post(&[], "a task").await;
    h.sql(&fault_triggers()).await;
    h.fault("convert").await;
    let h = h.start().await;
    assert_eq!(h.state(human).await, RoutingState::NeedsRouting);
    h.no_fault().await;
    h.sink.take();

    h.clock.advance(2 * TIME_LIMIT);
    h.until("the time limit ends", || async {
        h.state(agent_seq).await == RoutingState::NeedsHuman
            && h.state(human).await != RoutingState::NeedsRouting
    })
    .await;
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    assert!(
        h.deliveries(human)
            .await
            .iter()
            .all(|row| !row.needs_routing && !row.reflagged)
    );
    let escalated: Vec<Seq> = h
        .room_events()
        .await
        .into_iter()
        .filter_map(|kind| match kind {
            RoomEventKind::RoutingEscalated { seq } => Some(seq),
            _ => None,
        })
        .collect();
    assert_eq!(escalated, [agent_seq]);
    h.until("the event of the converted message", || async {
        h.sink.events().iter().any(|event| {
            matches!(event, UiEvent::MessageAppended(view)
                if view.seq == human && view.routing_state == RoutingState::Addressed)
        })
    })
    .await;
}

/// P3-6: `recover` never escalates a message of the human. A gate delivery of such a message at its last attempt fails, and
/// the message becomes a normal message in the same transaction.
#[tokio::test]
async fn recover_never_escalates_a_message_of_the_human() {
    let (mut h, _agent_seq, _worktree) = earlier_with_moderator().await;
    let human = h.human_post(&[], "a task").await;
    h.set_delivery(
        human,
        LEAD,
        "state = 'in_turn', input_id = 'old', attempts = 2",
    )
    .await;
    h.writer.recover().await.unwrap();
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    let row = h.delivery_to(human, LEAD).await.unwrap();
    assert_eq!(
        (row.state, row.needs_routing),
        (DeliveryState::Failed, false)
    );
    assert!(
        !h.room_events()
            .await
            .iter()
            .any(|kind| matches!(kind, RoomEventKind::RoutingEscalated { seq } if *seq == human))
    );
}

/// P3-5: the conversion in the claim of the moderator sends
/// `message://appended` of each converted message and `room://changed`.
#[tokio::test]
async fn the_conversion_in_the_claim_sends_the_message_event() {
    let h = Harness::moderated(&["a"]).await;
    let human = h.human_post(&["a"], "a task").await;
    // An unconverted message of the human, as after a failed upgrade, and
    // a gate item, so that the moderator has a turn.
    set_state(&h, &[human], "needs_routing").await;
    let agent = h.agent_post("a", &[], "who takes this").await;
    h.sink.take();
    let Claim::Batch(batch) = h.claim(LEAD, "in-1").await else {
        panic!("no batch");
    };
    assert!(batch.items.iter().any(|item| item.seq == agent));
    assert!(!batch.items.iter().any(|item| item.seq == human));
    assert_eq!(h.state(human).await, RoutingState::Addressed);
    let events = h.sink.take();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, UiEvent::MessageAppended(view)
            if view.seq == human && view.routing_state == RoutingState::Addressed)),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, UiEvent::RoomChanged(room) if room.id == h.room.id))
    );
}
