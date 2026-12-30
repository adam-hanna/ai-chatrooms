//! #459, issue 4 (`docs/design-agent-view.md`, sections 6.3 and 6.6): the
//! hub step `ModeratorControl` of the control tools `stop_turn`, `compact`
//! and `restart`, through the real hub.
//!
//! Each test runs the real hub task on a temporary database, with a manual
//! wall clock that the hub and the store share. One recording log is the
//! event sink and the `SupervisorLink` of the hub, so a test sees the order
//! of the room events and of the signals. The test plays the supervisor: it
//! writes the stored status of each member with `set_member_status`. No test
//! needs a CLI. A fault in a write comes from a second connection to the
//! database of the test.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ai_chatrooms::clock::{SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{
    ControlAction, ControlReceipt, HubError, HubHandle, HubOptions, SupervisorLink, spawn_hub_with,
};
use ai_chatrooms::model::{
    ContextRequest, ContextTrigger, ControlKind, ControlStatus, MAX_CONTROLS_PER_AGENT_HOUR,
    MAX_CONTROLS_PER_ROOM_HOUR, MemberId, MemberKind, MemberState, MemberStatus, ModeratorSettings,
    NewAgent, NewModerator, NewRoom, PermissionPreset, ProviderId, QueuedContext, Room, RoomAction,
    RoomEventKind, RoomSettings, SessionId, SessionOrigin, StopBy, UnixMillis,
};
use ai_chatrooms::store::{DATABASE_FILE, HubWriter, Store};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// The name of the moderator.
const LEAD: &str = "lead";

/// The window of the guardrail: one hour, in milliseconds.
const HOUR: UnixMillis = 60 * 60 * 1000;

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

/// One entry of the log: a room event of the sink, or a signal of the link.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// `room://event` with this kind.
    Event(RoomEventKind),
    /// `SupervisorLink::stop_turn`.
    StopTurn(MemberId, StopBy),
    /// `SupervisorLink::context_request`.
    Context(MemberId, ContextRequest, ContextTrigger),
}

/// The event sink and the link of the hub, in one order.
#[derive(Default)]
struct Log {
    entries: Mutex<Vec<Entry>>,
}

impl Log {
    fn push(&self, entry: Entry) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(entry);
    }

    /// The entries since the last take.
    fn take(&self) -> Vec<Entry> {
        std::mem::take(&mut *self.entries.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventSink for Log {
    fn emit(&self, event: UiEvent) {
        if let UiEvent::RoomEvent(view) = event {
            self.push(Entry::Event(view.kind));
        }
    }
}

impl SupervisorLink for Log {
    fn member_added(&self, _member: MemberId) {}

    fn wake(&self, _member: MemberId) {}

    fn stop_member(&self, _member: MemberId, _end_session: bool) {}

    fn stop_turn(&self, member: MemberId, by: StopBy) {
        self.push(Entry::StopTurn(member, by));
    }

    fn context_request(&self, member: MemberId, request: ContextRequest, trigger: ContextTrigger) {
        self.push(Entry::Context(member, request, trigger));
    }
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    clock: Arc<ManualClock>,
    log: Arc<Log>,
    hub: HubHandle,
    task: JoinHandle<()>,
    room: Room,
}

fn spawn(
    store: &Store,
    clock: &Arc<ManualClock>,
    log: &Arc<Log>,
    writer: HubWriter,
) -> (HubHandle, JoinHandle<()>) {
    spawn_hub_with(
        writer,
        store.clone(),
        Arc::clone(log) as Arc<dyn SupervisorLink>,
        Arc::clone(log) as Arc<dyn EventSink>,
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

fn moderator(prompt: &str) -> NewModerator {
    NewModerator {
        name: LEAD.into(),
        settings: ModeratorSettings {
            about: String::new(),
            provider: ProviderId::from("fake"),
            model: None,
            effort: None,
            prompt: prompt.into(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

fn stop() -> ControlAction {
    ControlAction::StopTurn
}

fn compact(keep: Option<&str>) -> ControlAction {
    ControlAction::Compact {
        keep: keep.map(str::to_owned),
    }
}

fn status(state: MemberState) -> MemberStatus {
    MemberStatus::new(state)
}

fn queued(state: MemberState, queued: QueuedContext) -> MemberStatus {
    MemberStatus {
        queued: Some(queued),
        ..MemberStatus::new(state)
    }
}

impl Harness {
    /// A running room with these agents and the moderator `lead`. Each
    /// member is `idle`.
    async fn new(agents: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(SystemClock.now());
        let store = open_store(dir.path(), &clock).await;
        let writer = store.take_hub_writer().unwrap();
        let log = Arc::new(Log::default());
        let (hub, task) = spawn(&store, &clock, &log, writer);
        let spec = NewRoom {
            full_auto: false,
            name: "room".into(),
            brief: String::new(),
            repo_path: dir.path().to_string_lossy().into_owned(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: agents.iter().map(|name| new_agent(name)).collect(),
            moderator: Some(moderator("keep order")),
        };
        let snapshot = hub.create_room(spec).await.unwrap();
        let room = store.room(&snapshot.room.id).await.unwrap().unwrap();
        let h = Self {
            dir,
            store,
            clock,
            log,
            hub,
            task,
            room,
        };
        for member in h.store.members(&h.room.id).await.unwrap() {
            if member.kind == MemberKind::Agent {
                h.set_status(&member.name, status(MemberState::Idle)).await;
            }
        }
        h.log.take();
        h
    }

    async fn id(&self, name: &str) -> MemberId {
        self.store
            .members(&self.room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
            .id
    }

    async fn set_status(&self, name: &str, status: MemberStatus) {
        let id = self.id(name).await;
        self.hub.set_member_status(id, status).await.unwrap();
    }

    /// A control tool of `caller` on `target`.
    async fn control_by(
        &self,
        caller: &str,
        target: &str,
        action: ControlAction,
    ) -> Result<ControlReceipt, HubError> {
        let caller = self.id(caller).await;
        self.hub
            .moderator_control(caller, target.to_owned(), action)
            .await
    }

    /// A control tool of the moderator on `target`.
    async fn control(
        &self,
        target: &str,
        action: ControlAction,
    ) -> Result<ControlReceipt, HubError> {
        self.control_by(LEAD, target, action).await
    }

    /// The stored `moderator_control` room events, oldest first.
    async fn control_events(&self) -> Vec<RoomEventKind> {
        self.store
            .room_events(&self.room.id, None, 1_000)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .filter(|kind| matches!(kind, RoomEventKind::ModeratorControl { .. }))
            .collect()
    }

    /// A stop and a start of the core: `recover`, then a new hub task.
    async fn restart(&mut self) {
        self.hub.shutdown().await;
        (&mut self.task).await.unwrap();
        self.store.close().await;
        self.store = open_store(self.dir.path(), &self.clock).await;
        let mut writer = self.store.take_hub_writer().unwrap();
        writer.recover().await.unwrap();
        let (hub, task) = spawn(&self.store, &self.clock, &self.log, writer);
        self.hub = hub;
        self.task = task;
        self.hub.ready().await.unwrap();
        self.log.take();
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
}

fn receipt(member: &str, action: ControlKind, status: ControlStatus) -> ControlReceipt {
    ControlReceipt {
        member: member.to_owned(),
        action,
        status,
    }
}

// ---------------------------------------------------------------------------
// The effects: the event, then the signal, then the answer

/// Each tool writes its room event with the target, the caller and the keep
/// flag. The sink gets the event before the link gets the signal. A stop
/// is `asked`, and a compaction and a restart are `queued`.
#[tokio::test]
async fn each_tool_writes_its_event_then_sends_its_signal() {
    let h = Harness::new(&["a", "b"]).await;
    let a = h.id("a").await;
    let lead = h.id(LEAD).await;

    h.set_status("a", status(MemberState::Running)).await;
    h.log.take();
    assert_eq!(
        h.control("a", stop()).await.unwrap(),
        receipt("a", ControlKind::StopTurn, ControlStatus::Asked)
    );
    let event = RoomEventKind::ModeratorControl {
        member: a.clone(),
        by: lead.clone(),
        action: ControlKind::StopTurn,
        keep: false,
    };
    assert_eq!(
        h.log.take(),
        vec![
            Entry::Event(event.clone()),
            Entry::StopTurn(a.clone(), StopBy::Moderator)
        ]
    );

    // A stop in `needs_approval` also asks.
    h.set_status("a", status(MemberState::NeedsApproval)).await;
    assert_eq!(
        h.control("a", stop()).await.unwrap().status,
        ControlStatus::Asked
    );

    h.set_status("a", status(MemberState::Idle)).await;
    h.log.take();
    assert_eq!(
        h.control("@a", compact(Some("the plan"))).await.unwrap(),
        receipt("a", ControlKind::Compact, ControlStatus::Queued)
    );
    assert_eq!(
        h.log.take(),
        vec![
            Entry::Event(RoomEventKind::ModeratorControl {
                member: a.clone(),
                by: lead.clone(),
                action: ControlKind::Compact,
                keep: true,
            }),
            Entry::Context(
                a.clone(),
                ContextRequest::Compact {
                    keep: Some("the plan".to_owned())
                },
                ContextTrigger::Moderator
            )
        ]
    );

    assert_eq!(
        h.control("a", compact(None)).await.unwrap().status,
        ControlStatus::Queued
    );
    assert_eq!(
        h.log.take(),
        vec![
            Entry::Event(RoomEventKind::ModeratorControl {
                member: a.clone(),
                by: lead.clone(),
                action: ControlKind::Compact,
                keep: false,
            }),
            Entry::Context(
                a.clone(),
                ContextRequest::Compact { keep: None },
                ContextTrigger::Moderator
            )
        ]
    );

    // A restart in `running` waits for idle: the hub only signals.
    h.set_status("b", status(MemberState::Running)).await;
    h.log.take();
    let b = h.id("b").await;
    assert_eq!(
        h.control("b", ControlAction::Restart).await.unwrap(),
        receipt("b", ControlKind::Restart, ControlStatus::Queued)
    );
    assert_eq!(
        h.log.take(),
        vec![
            Entry::Event(RoomEventKind::ModeratorControl {
                member: b.clone(),
                by: lead.clone(),
                action: ControlKind::Restart,
                keep: false,
            }),
            Entry::Context(b, ContextRequest::Restart, ContextTrigger::Moderator)
        ]
    );
    assert_eq!(h.control_events().await.len(), 5);
}

/// A failed write of the room event fails the call: no signal and no count.
#[tokio::test]
async fn a_failed_event_write_fails_the_call_and_sends_no_signal() {
    let h = Harness::new(&["a"]).await;
    h.set_status("a", status(MemberState::Running)).await;
    h.log.take();
    h.sql(&[
        "CREATE TRIGGER test_fault_event BEFORE INSERT ON room_events \
             BEGIN SELECT RAISE(ABORT, 'test fault: event'); END"
            .to_owned(),
    ])
    .await;
    assert!(matches!(
        h.control("a", stop()).await,
        Err(HubError::Store(_))
    ));
    assert!(matches!(
        h.control("a", compact(Some("k"))).await,
        Err(HubError::Store(_))
    ));
    assert_eq!(h.log.take(), vec![]);
    h.sql(&["DROP TRIGGER test_fault_event".to_owned()]).await;
    assert!(h.control_events().await.is_empty());
    // The hub goes on.
    assert_eq!(
        h.control("a", stop()).await.unwrap().status,
        ControlStatus::Asked
    );
}

// ---------------------------------------------------------------------------
// The checks of section 6.3, in their order

/// Step 1: only the active moderator, with a session that was not
/// replaced. An agent gets `NotModerator`, also with a known target.
#[tokio::test]
async fn only_the_moderator_can_use_the_tools() {
    let h = Harness::new(&["a", "b"]).await;
    h.set_status("b", status(MemberState::Running)).await;
    for action in [stop(), compact(None), ControlAction::Restart] {
        assert!(matches!(
            h.control_by("a", "b", action).await,
            Err(HubError::NotModerator)
        ));
    }
    // Before the check of the target.
    assert!(matches!(
        h.control_by("a", "nobody", stop()).await,
        Err(HubError::NotModerator)
    ));
    assert!(h.log.take().is_empty());
    assert!(h.control_events().await.is_empty());
}

/// Step 1: a session of the moderator that was replaced decides nothing,
/// before each other check. The events of the moderator before the replace
/// still count.
#[tokio::test]
async fn a_replaced_session_gets_session_replaced_and_its_events_count() {
    let h = Harness::new(&["a"]).await;
    let lead = h.id(LEAD).await;
    let old = h
        .store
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
    h.set_status("a", status(MemberState::Running)).await;
    for _ in 0..MAX_CONTROLS_PER_AGENT_HOUR {
        h.control("a", stop()).await.unwrap();
    }
    h.hub
        .set_moderator(h.room.id.clone(), moderator("a new prompt"))
        .await
        .unwrap();
    h.log.take();
    for target in ["a", "nobody"] {
        assert!(matches!(
            h.control(target, stop()).await,
            Err(HubError::SessionReplaced)
        ));
    }
    assert!(h.log.take().is_empty());

    // The new session of the same member: the count of the hour stays.
    h.store.supervisor().end_session(&old).await.unwrap();
    h.store
        .supervisor()
        .open_session(
            &lead,
            &SessionId::from("new-session"),
            SessionOrigin::Started,
            ai_chatrooms::model::Route::Subscription,
            1,
        )
        .await
        .unwrap();
    assert!(matches!(
        h.control("a", stop()).await,
        Err(HubError::ControlLimit { name }) if name == "a"
    ));
}

/// Step 2: a closed room refuses with `InvalidRoomState`, before the target.
/// A paused room is no reason to refuse.
#[tokio::test]
async fn a_closed_room_refuses_and_a_paused_room_does_not() {
    let h = Harness::new(&["a"]).await;
    h.set_status("a", status(MemberState::Running)).await;
    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Pause)
        .await
        .unwrap();
    assert_eq!(
        h.control("a", stop()).await.unwrap().status,
        ControlStatus::Asked
    );
    assert_eq!(
        h.control("a", compact(None)).await.unwrap().status,
        ControlStatus::Queued
    );

    h.hub
        .set_room_state(h.room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.log.take();
    for target in ["a", "nobody"] {
        assert!(matches!(
            h.control(target, ControlAction::Restart).await,
            Err(HubError::InvalidRoomState { .. })
        ));
    }
    assert!(h.log.take().is_empty());
    assert_eq!(h.control_events().await.len(), 2);
}

/// Step 3: an unknown name, the human and a removed agent get
/// `UnknownMember` with the list of the active agents.
#[tokio::test]
async fn an_unknown_or_removed_member_gets_unknown_member() {
    let h = Harness::new(&["a", "b"]).await;
    let b = h.id("b").await;
    h.hub.remove_member(b).await.unwrap();
    h.log.take();
    for target in ["nobody", "human", "b"] {
        match h.control(target, compact(None)).await {
            Err(HubError::UnknownMember { name, mut members }) => {
                assert_eq!(name, target);
                members.sort();
                assert_eq!(members, vec!["a".to_owned(), LEAD.to_owned()]);
            }
            other => panic!("{target}: {other:?}"),
        }
    }
    assert!(h.log.take().is_empty());
}

/// Step 4: the moderator cannot stop its own turn, but it can compact and
/// restart itself.
#[tokio::test]
async fn the_moderator_cannot_stop_itself_but_can_compact_and_restart_itself() {
    let h = Harness::new(&["a"]).await;
    let lead = h.id(LEAD).await;
    h.set_status(LEAD, status(MemberState::Running)).await;
    h.log.take();
    assert!(matches!(
        h.control(LEAD, stop()).await,
        Err(HubError::ControlSelf)
    ));
    assert!(h.log.take().is_empty());
    assert_eq!(
        h.control(LEAD, compact(None)).await.unwrap(),
        receipt(LEAD, ControlKind::Compact, ControlStatus::Queued)
    );
    let entries = h.log.take();
    assert_eq!(
        entries.last(),
        Some(&Entry::Context(
            lead.clone(),
            ContextRequest::Compact { keep: None },
            ContextTrigger::Moderator
        ))
    );
    assert_eq!(
        h.control(LEAD, ControlAction::Restart)
            .await
            .unwrap()
            .status,
        ControlStatus::Queued
    );
    assert_eq!(
        h.log.take().last(),
        Some(&Entry::Context(
            lead,
            ContextRequest::Restart,
            ContextTrigger::Moderator
        ))
    );
}

/// Step 5: an agent in `error` or `stopped` gets `ControlUnavailable` with
/// its name and its state, for each tool.
#[tokio::test]
async fn an_agent_in_error_or_stopped_is_unavailable() {
    let h = Harness::new(&["a"]).await;
    for state in [MemberState::Error, MemberState::Stopped] {
        h.set_status("a", status(state)).await;
        h.log.take();
        for action in [stop(), compact(Some("k")), ControlAction::Restart] {
            match h.control("a", action).await {
                Err(HubError::ControlUnavailable { name, state: got }) => {
                    assert_eq!((name.as_str(), got), ("a", state));
                }
                other => panic!("{state:?}: {other:?}"),
            }
        }
    }
    assert!(h.log.take().is_empty());
    assert!(h.control_events().await.is_empty());
}

/// Step 7: a stop when the agent runs no turn is `not_running`, and a
/// compaction or a restart while a request waits or a step runs is
/// `already_queued`. No event, no signal and no count.
#[tokio::test]
async fn the_answers_that_change_nothing_write_nothing_and_count_nothing() {
    let h = Harness::new(&["a"]).await;
    for state in [
        MemberState::Idle,
        MemberState::Starting,
        MemberState::Held,
        MemberState::Compacting,
    ] {
        h.set_status("a", status(state)).await;
        h.log.take();
        assert_eq!(
            h.control("a", stop()).await.unwrap(),
            receipt("a", ControlKind::StopTurn, ControlStatus::NotRunning),
            "{state:?}"
        );
    }
    for (status, action) in [
        (status(MemberState::Compacting), compact(Some("k"))),
        (status(MemberState::Compacting), ControlAction::Restart),
        (
            queued(MemberState::Running, QueuedContext::Compact),
            ControlAction::Restart,
        ),
        (
            queued(MemberState::Held, QueuedContext::Restart),
            compact(None),
        ),
    ] {
        h.set_status("a", status).await;
        h.log.take();
        let kind = action.kind();
        assert_eq!(
            h.control("a", action).await.unwrap(),
            receipt("a", kind, ControlStatus::AlreadyQueued)
        );
    }
    assert!(h.log.take().is_empty());
    assert!(h.control_events().await.is_empty());
    // They never reach the limit.
    h.set_status("a", status(MemberState::Idle)).await;
    for _ in 0..MAX_CONTROLS_PER_AGENT_HOUR * 2 {
        assert_eq!(
            h.control("a", stop()).await.unwrap().status,
            ControlStatus::NotRunning
        );
    }
    assert_eq!(
        h.control("a", compact(None)).await.unwrap().status,
        ControlStatus::Queued
    );
}

// ---------------------------------------------------------------------------
// The guardrail of section 6.6

/// Six actions on one agent in one hour: the seventh gets `ControlLimit`.
/// The other agents and each tool share the room count. The count comes
/// from stored rows, so it holds after a restart of the hub. An action of
/// the hour before goes out of the window.
#[tokio::test]
async fn the_limit_of_one_agent_holds_across_a_restart_and_ends_after_an_hour() {
    let mut h = Harness::new(&["a", "b"]).await;
    h.set_status("a", status(MemberState::Running)).await;
    let first = h.clock.now();
    h.control("a", stop()).await.unwrap();
    h.clock.advance(1_000);
    h.control("a", compact(None)).await.unwrap();
    h.control("a", ControlAction::Restart).await.unwrap();
    h.restart().await;
    h.set_status("a", status(MemberState::Running)).await;
    for _ in 3..MAX_CONTROLS_PER_AGENT_HOUR {
        assert_eq!(
            h.control("a", stop()).await.unwrap().status,
            ControlStatus::Asked
        );
    }
    h.log.take();
    for action in [stop(), compact(None), ControlAction::Restart] {
        assert!(matches!(
            h.control("a", action).await,
            Err(HubError::ControlLimit { name }) if name == "a"
        ));
    }
    assert!(h.log.take().is_empty());
    // Another agent is not at the limit.
    h.set_status("b", status(MemberState::Running)).await;
    h.control("b", stop()).await.unwrap();

    // At one hour after the first action it still counts; one millisecond
    // later it does not.
    let now = h.clock.now();
    h.clock.advance(first + HOUR - now);
    assert!(matches!(
        h.control("a", stop()).await,
        Err(HubError::ControlLimit { .. })
    ));
    h.clock.advance(1);
    assert_eq!(
        h.control("a", stop()).await.unwrap().status,
        ControlStatus::Asked
    );
    assert!(matches!(
        h.control("a", stop()).await,
        Err(HubError::ControlLimit { .. })
    ));
    let error = h.control("a", stop()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "you used {MAX_CONTROLS_PER_AGENT_HOUR} control actions on \"a\" in the last hour; ask the human"
        )
    );
}

/// Thirty actions in the room in one hour: the next action on any agent
/// gets `RoomControlLimit`, also on an agent with no action.
#[tokio::test]
async fn the_limit_of_the_room_counts_each_agent() {
    let agents = ["a", "b", "c", "d", "e", "f"];
    let h = Harness::new(&agents).await;
    let per_agent = MAX_CONTROLS_PER_AGENT_HOUR;
    let full = (MAX_CONTROLS_PER_ROOM_HOUR / per_agent) as usize;
    assert!(full < agents.len(), "the room needs one more agent");
    for name in agents {
        h.set_status(name, status(MemberState::Running)).await;
    }
    let mut count = 0;
    for name in &agents[..full] {
        for _ in 0..per_agent {
            if count < MAX_CONTROLS_PER_ROOM_HOUR {
                h.control(name, stop()).await.unwrap();
                count += 1;
            }
        }
    }
    let rest = agents[full];
    while count < MAX_CONTROLS_PER_ROOM_HOUR {
        h.control(rest, stop()).await.unwrap();
        count += 1;
    }
    h.log.take();
    let last = agents[agents.len() - 1];
    assert!(matches!(
        h.control(last, compact(None)).await,
        Err(HubError::RoomControlLimit)
    ));
    assert!(h.log.take().is_empty());
    assert_eq!(
        h.control_events().await.len(),
        MAX_CONTROLS_PER_ROOM_HOUR as usize
    );
}

/// Review of PR #469, P3-9: two calls at the same time at the count of 5
/// on one agent. The hub task runs one command at a time, so exactly one
/// passes and the other gets `ControlLimit`.
#[tokio::test]
async fn two_calls_at_once_at_the_limit_pass_only_one() {
    let h = Harness::new(&["a"]).await;
    h.set_status("a", status(MemberState::Running)).await;
    for _ in 1..MAX_CONTROLS_PER_AGENT_HOUR {
        h.control("a", stop()).await.unwrap();
    }
    h.log.take();
    let (first, second) = tokio::join!(h.control("a", stop()), h.control("a", compact(Some("k"))));
    let passed = [&first, &second]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    assert_eq!(passed, 1, "{first:?} {second:?}");
    assert!(
        [&first, &second]
            .iter()
            .any(|result| matches!(result, Err(HubError::ControlLimit { name }) if name == "a")),
        "{first:?} {second:?}"
    );
    assert_eq!(
        h.control_events().await.len(),
        MAX_CONTROLS_PER_AGENT_HOUR as usize
    );
    // One event and one signal.
    let entries = h.log.take();
    assert_eq!(entries.len(), 2, "{entries:?}");
}
