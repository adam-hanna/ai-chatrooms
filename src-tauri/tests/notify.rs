//! The notifier through the real hub and store (`docs/design-m4.md`,
//! section 10; issue #328).
//!
//! Each test wraps a `RecordingSink` in a `Notifier` with a recording
//! stand-in desktop, never a real system notification. The merge window
//! is short, so that a test does not wait 10 s; the unit tests of
//! `notify::rules` test the window of 10 s itself.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ai_chatrooms::cli_env::{ProviderOptions, ProviderService};
use ai_chatrooms::commands::{
    get_notification_settings_with, send_test_notification_with, set_notification_settings_with,
};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{HubHandle, PostOrigin, SupervisorLink, spawn_hub};
use ai_chatrooms::model::{
    ApprovalId, ApprovalState, ApprovalView, MemberId, MemberState, MemberStatus, MemberView,
    MessageDraft, NewAgent, NewRoom, NotificationSettings, PermissionPreset, ProviderId, Room,
    RoomAction, RoomEventKind, RoomEventView, RoomSettings, RoomSummary, Route,
};
use ai_chatrooms::notify::{Desktop, Notices, Notifier, NotifierOptions, Permission, TEST_TEXT};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::state::{Core, CoreParts};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::supervisor::supervisor_channel;

/// A text that each test posts or puts in an input. No notice may hold it.
const MARKER: &str = "SECRET-MARKER-4242";

/// The window of the tests.
const WINDOW: Duration = Duration::from_millis(300);

/// A stand-in desktop that records each notice.
struct RecordingDesktop {
    focused: AtomicBool,
    permission: Mutex<Permission>,
    requests: AtomicUsize,
    shown: Mutex<Vec<String>>,
    /// While a test holds this lock, `is_focused` waits.
    gate: Mutex<()>,
}

impl RecordingDesktop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            focused: AtomicBool::new(false),
            permission: Mutex::new(Permission::Granted),
            requests: AtomicUsize::new(0),
            shown: Mutex::new(Vec::new()),
            gate: Mutex::new(()),
        })
    }

    fn shown(&self) -> Vec<String> {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_permission(&self, permission: Permission) {
        *self.permission.lock().unwrap() = permission;
    }
}

impl Desktop for RecordingDesktop {
    fn is_focused(&self) -> bool {
        let _gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.focused.load(Ordering::SeqCst)
    }

    fn permission(&self) -> Result<Permission, String> {
        Ok(*self.permission.lock().unwrap())
    }

    fn request_permission(&self) -> Result<Permission, String> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        let mut permission = self.permission.lock().unwrap();
        if *permission == Permission::Ask {
            *permission = Permission::Granted;
        }
        Ok(*permission)
    }

    fn show(&self, text: &str) -> Result<(), String> {
        self.shown.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

struct NoLink;

impl SupervisorLink for NoLink {
    fn member_added(&self, _member: MemberId) {}
    fn wake(&self, _member: MemberId) {}
    fn stop_member(&self, _member: MemberId, _end_session: bool) {}
}

struct Harness {
    dir: tempfile::TempDir,
    store: Store,
    sink: Arc<RecordingSink>,
    desktop: Arc<RecordingDesktop>,
    notifier: Arc<Notifier>,
    hub: HubHandle,
}

fn options() -> NotifierOptions {
    NotifierOptions {
        window: WINDOW,
        focus_cache: Duration::ZERO,
        ..NotifierOptions::default()
    }
}

fn agent(name: &str) -> NewAgent {
    NewAgent {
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

impl Harness {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        Self::on(dir, store, options()).await
    }

    async fn on(dir: tempfile::TempDir, store: Store, options: NotifierOptions) -> Self {
        let sink = Arc::new(RecordingSink::new());
        let desktop = RecordingDesktop::new();
        let (notifier, _task) = Notifier::start(
            Arc::clone(&sink) as Arc<dyn EventSink>,
            store.clone(),
            Arc::clone(&desktop) as Arc<dyn Desktop>,
            options,
        )
        .await;
        let writer = store.take_hub_writer().unwrap();
        let (hub, _task) = spawn_hub(
            writer,
            store.clone(),
            Arc::new(NoLink),
            Arc::clone(&notifier) as Arc<dyn EventSink>,
        );
        Self {
            dir,
            store,
            sink,
            desktop,
            notifier,
            hub,
        }
    }

    async fn room(&self, name: &str) -> Room {
        let spec = NewRoom {
            name: name.into(),
            brief: "the brief".into(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: vec![agent("impl"), agent("review")],
        };
        let snapshot = self.hub.create_room(spec).await.unwrap();
        self.store.room(&snapshot.room.id).await.unwrap().unwrap()
    }

    async fn member(&self, room: &Room, name: &str) -> MemberId {
        self.store
            .members(&room.id)
            .await
            .unwrap()
            .into_iter()
            .find(|member| member.name == name)
            .unwrap()
            .id
    }

    async fn status(&self, member: &MemberId, state: MemberState, route: Option<Route>) {
        let mut status = MemberStatus::new(state);
        status.route = route;
        self.hub
            .set_member_status(member.clone(), status)
            .await
            .unwrap();
    }

    async fn route(&self, member: &MemberId, route: Route) {
        self.hub
            .member_event(
                member.clone(),
                RoomEventKind::RouteChanged {
                    member: member.clone(),
                    route,
                },
            )
            .await
            .unwrap();
    }

    fn approval(&self, room: &Room, member: &MemberId, id: &str, state: ApprovalState) {
        self.notifier
            .emit(UiEvent::ApprovalChanged(approval(room, member, id, state)));
    }

    async fn quiet(&self, room: &Room, quiet: bool) {
        let mut row = self.store.room(&room.id).await.unwrap().unwrap();
        row.quiet = quiet;
        let members = self.store.members(&room.id).await.unwrap();
        self.notifier
            .emit(UiEvent::RoomChanged(RoomSummary::from_room(
                &row, &members, 0,
            )));
    }

    /// Waits until `count` notices are shown, then one more window, and
    /// returns each notice.
    async fn notices(&self, count: usize) -> Vec<String> {
        let start = Instant::now();
        while self.desktop.shown().len() < count {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "only {:?}",
                self.desktop.shown()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(WINDOW * 2).await;
        let shown = self.desktop.shown();
        for text in &shown {
            assert!(
                !text.contains(MARKER),
                "a notice holds private text: {text}"
            );
            assert!(!text.contains('/'), "a notice holds a path: {text}");
        }
        shown
    }

    async fn core(&self) -> Core {
        let store = self.store.clone();
        let (supervisors, _rx) = supervisor_channel();
        let factories: Vec<Arc<dyn DriverFactory>> = Vec::new();
        let providers = ProviderService::start_with(
            factories,
            store.clone(),
            Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
            ProcessManager::without_watchdog(store.process_log()),
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
        )
        .await;
        Core::from_parts(
            CoreParts::new(
                "test",
                "0",
                store,
                self.hub.clone(),
                supervisors,
                providers,
                Arc::clone(&self.notifier) as Arc<dyn EventSink>,
            )
            .with_notices(Arc::clone(&self.notifier) as Arc<dyn Notices>),
        )
    }
}

fn approval(room: &Room, member: &MemberId, id: &str, state: ApprovalState) -> ApprovalView {
    ApprovalView {
        id: ApprovalId::from(id),
        room_id: room.id.clone(),
        member_id: member.clone(),
        member_name: Some(MARKER.into()),
        room_name: Some(MARKER.into()),
        tool: "Bash".into(),
        input: format!("{{\"command\":\"cat /home/{MARKER}\"}}"),
        cwd: Some(format!("/work/{MARKER}")),
        note: Some(MARKER.into()),
        state,
        reason: None,
        remember: false,
        created_at: 0,
        answered_at: None,
    }
}

#[tokio::test]
async fn an_approval_notice_arrives_with_the_names_of_the_store_and_no_private_text() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    // A message with the marker goes through the notifier: no notice.
    h.hub
        .post(
            PostOrigin::Human {
                room: room.id.clone(),
            },
            MessageDraft {
                to: vec!["impl".into()],
                body: format!("Please read {MARKER} at /home/{MARKER}"),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await
        .unwrap();
    h.approval(&room, &member, "a1", ApprovalState::Open);
    assert_eq!(h.notices(1).await, ["\"billing\": \"impl\" needs approval"]);
    // The wrapped sink got each event, in the order of `emit`.
    let names: Vec<&str> = h.sink.events().iter().map(UiEvent::name).collect();
    assert!(names.contains(&"message://appended"));
    assert_eq!(names.last(), Some(&"approval://changed"));
}

#[tokio::test]
async fn each_trigger_gives_its_text_and_the_quiet_toggle_is_off_by_default() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let other = h.member(&room, "review").await;

    // Agent error: from another state.
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    // The API key.
    h.route(&other, Route::ApiKey).await;
    // A guardrail (the hub writes it; the supervisor cannot report it).
    h.notifier.emit(UiEvent::RoomEvent(RoomEventView {
        id: 1_000_000,
        room_id: room.id.clone(),
        at_seq: 1,
        kind: RoomEventKind::TurnLimitHit {
            member: other.clone(),
            limit: 3,
            until: 0,
        },
        created_at: 0,
    }));
    // Quiet: off by default.
    h.quiet(&room, false).await;
    h.quiet(&room, true).await;
    let mut shown = h.notices(3).await;
    shown.sort();
    assert_eq!(
        shown,
        [
            "\"billing\": \"impl\" stopped with an error",
            "\"billing\": \"review\" now uses your API key",
            "\"billing\": a guardrail held a message (turn limit)",
        ]
    );

    // With the quiet toggle on.
    let settings = NotificationSettings {
        quiet: true,
        ..NotificationSettings::default()
    };
    h.store.set_notification_settings(&settings).await.unwrap();
    h.quiet(&room, false).await;
    h.quiet(&room, true).await;
    assert_eq!(h.notices(4).await.last().unwrap(), "\"billing\" is quiet");
}

#[tokio::test]
async fn a_toggle_that_is_off_stops_only_its_kind() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let core = h.core().await;
    let mut settings = get_notification_settings_with(&core).await.unwrap();
    settings.approval = false;
    settings.api_key_route = false;
    set_notification_settings_with(&core, settings)
        .await
        .unwrap();
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.route(&member, Route::ApiKey).await;
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    assert_eq!(
        h.notices(1).await,
        ["\"billing\": \"impl\" stopped with an error"]
    );
}

#[tokio::test]
async fn a_burst_in_the_window_merges_into_one_notice_with_a_count() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let other = h.member(&room, "review").await;
    for (id, who) in [("a1", &member), ("a2", &other), ("a3", &member)] {
        h.approval(&room, who, id, ApprovalState::Open);
    }
    // A repeat of an open request and a closed one add nothing.
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.approval(&room, &member, "a9", ApprovalState::Closed);
    assert_eq!(h.notices(1).await, ["\"billing\": 3 approvals wait"]);
}

#[tokio::test]
async fn the_global_limit_holds_a_storm_of_many_rooms() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let window = Duration::from_secs(1);
    let h = Harness::on(
        dir,
        store,
        NotifierOptions {
            max_per_window: 2,
            window,
            ..options()
        },
    )
    .await;
    let mut rooms = Vec::new();
    for index in 0..5 {
        let room = h.room(&format!("room-{index}")).await;
        let member = h.member(&room, "impl").await;
        rooms.push((room, member));
    }
    for (index, (room, member)) in rooms.iter().enumerate() {
        h.approval(room, member, &format!("a{index}"), ApprovalState::Open);
    }
    // Two notices in the first window, then at most two in each next
    // window: the third comes one window after the first two.
    let start = Instant::now();
    while h.desktop.shown().len() < 2 {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let first = Instant::now();
    assert_eq!(h.desktop.shown().len(), 2);
    while h.desktop.shown().len() < 3 {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(first.elapsed() >= window - Duration::from_millis(100));
    assert_eq!(h.notices(5).await.len(), 5);
}

#[tokio::test]
async fn no_notice_while_the_window_is_focused_but_the_test_notice_goes() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.desktop.focused.store(true, Ordering::SeqCst);
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    tokio::time::sleep(WINDOW * 3).await;
    assert!(h.desktop.shown().is_empty());
    // The command goes through `Core::notices`.
    send_test_notification_with(&h.core().await).await.unwrap();
    assert_eq!(h.desktop.shown(), [TEST_TEXT]);
}

#[tokio::test]
async fn a_focus_that_comes_during_the_window_stops_the_notice() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let window = Duration::from_secs(2);
    let h = Harness::on(
        dir,
        store,
        NotifierOptions {
            window,
            ..options()
        },
    )
    .await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.approval(&room, &member, "a1", ApprovalState::Open);
    tokio::time::sleep(window / 4).await;
    h.desktop.focused.store(true, Ordering::SeqCst);
    tokio::time::sleep(window * 2).await;
    assert!(h.desktop.shown().is_empty());
}

#[tokio::test]
async fn a_deleted_room_and_a_missing_member_give_no_notice() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.hub.delete_room(room.id.clone()).await.unwrap();
    // A row that is gone at the read: a member of no room.
    let ghost = MemberId::from("ghost");
    let kept = h.room("kept").await;
    h.approval(&kept, &ghost, "a2", ApprovalState::Open);
    tokio::time::sleep(WINDOW * 3).await;
    assert!(h.desktop.shown().is_empty(), "{:?}", h.desktop.shown());
}

#[tokio::test]
async fn a_repeated_route_changed_gives_one_notice_and_a_restart_gives_none() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.route(&member, Route::ApiKey).await;
    h.status(&member, MemberState::Idle, Some(Route::ApiKey))
        .await;
    // Issue #347: a close and reopen writes a status with no route, and
    // the next launch repeats `RouteChanged(ApiKey)`.
    h.status(&member, MemberState::Starting, None).await;
    h.route(&member, Route::ApiKey).await;
    assert_eq!(
        h.notices(1).await,
        ["\"billing\": \"impl\" now uses your API key"]
    );

    // A restart: a new notifier on the same database. The stored route is
    // the key and the member is in error; neither gives a notice again.
    h.status(&member, MemberState::Error, Some(Route::ApiKey))
        .await;
    h.hub.shutdown().await;
    let Harness { dir, store, .. } = h;
    store.close().await;
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let h = Harness::on(dir, store, options()).await;
    h.route(&member, Route::ApiKey).await;
    h.status(&member, MemberState::Error, Some(Route::ApiKey))
        .await;
    h.approval(&room, &member, "a1", ApprovalState::Closed);
    tokio::time::sleep(WINDOW * 3).await;
    assert!(h.desktop.shown().is_empty(), "{:?}", h.desktop.shown());
}

#[tokio::test]
async fn emit_never_waits_for_the_task_and_a_full_queue_loses_only_signals() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let h = Harness::on(
        dir,
        store,
        NotifierOptions {
            capacity: 8,
            call_limit: Duration::from_secs(30),
            ..options()
        },
    )
    .await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.sink.take();
    // The task waits in its first focus check until the gate opens.
    let gate = h.desktop.gate.lock().unwrap();
    let start = Instant::now();
    for index in 0..500 {
        h.approval(&room, &member, &format!("a{index}"), ApprovalState::Open);
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(h.notifier.lost() > 0);
    // Each event still reached the wrapped sink, in order.
    let ids: Vec<String> = h
        .sink
        .take()
        .into_iter()
        .map(|event| match event {
            UiEvent::ApprovalChanged(view) => view.id.as_str().to_owned(),
            other => panic!("unexpected {}", other.name()),
        })
        .collect();
    let want: Vec<String> = (0..500).map(|index| format!("a{index}")).collect();
    assert_eq!(ids, want);
    drop(gate);
    let shown = h.notices(1).await;
    assert_eq!(shown.len(), 1);
    assert!(shown[0].ends_with("approvals wait"), "{shown:?}");
}

#[tokio::test]
async fn a_denied_permission_stops_each_notice_and_the_test_notice_says_so() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.desktop.set_permission(Permission::Denied);
    h.approval(&room, &member, "a1", ApprovalState::Open);
    tokio::time::sleep(WINDOW * 3).await;
    assert!(h.desktop.shown().is_empty());
    let error = send_test_notification_with(&h.core().await)
        .await
        .unwrap_err();
    assert!(error.message.contains("notification settings"), "{error:?}");
    assert!(h.desktop.shown().is_empty());
}

#[tokio::test]
async fn the_permission_is_asked_one_time_at_the_first_notice() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.desktop.set_permission(Permission::Ask);
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.notices(1).await;
    send_test_notification_with(&h.core().await).await.unwrap();
    assert_eq!(h.desktop.requests.load(Ordering::SeqCst), 1);
    assert_eq!(h.desktop.shown().len(), 2);
    // The member view of the store is the source of the member names.
    let view = MemberView::from_member(&h.store.member(&member).await.unwrap().unwrap(), 0);
    assert_eq!(view.name, "impl");
}
