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
use ai_chatrooms::error::ErrorKind;
use ai_chatrooms::events::{EventSink, RecordingSink, UiEvent};
use ai_chatrooms::hub::{HubHandle, PostOrigin, SupervisorLink, spawn_hub};
use ai_chatrooms::model::{
    ApprovalId, ApprovalState, ApprovalView, MemberId, MemberState, MemberStatus, MemberView,
    MessageDraft, NewAgent, NewRoom, NotificationSettings, PermissionPreset, ProviderId, Room,
    RoomAction, RoomEventKind, RoomEventView, RoomId, RoomSettings, RoomSummary, Route,
};
use ai_chatrooms::notify::{
    Desktop, NoticeKind, Notices, Notifier, NotifierOptions, Permission, PhoneNotice, PhoneNotices,
    StartState, TEST_TEXT,
};
use ai_chatrooms::process::ProcessManager;
use ai_chatrooms::state::{Core, CoreParts};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use ai_chatrooms::supervisor::supervisor_channel;

/// A text that each test posts or puts in an input. No notice may hold it.
const MARKER: &str = "SECRET-MARKER-4242";

/// The window of the tests.
const WINDOW: Duration = Duration::from_millis(300);

/// The time limit of one desktop call or store read of the notifier in the
/// tests. It is longer than each [`Hold`], so that a held focus check does
/// not end at the limit (the notifier then opens the window in the hold).
const CALL_LIMIT: Duration = Duration::from_secs(30);

/// A stand-in desktop that records each notice.
struct RecordingDesktop {
    focused: AtomicBool,
    permission: Mutex<Permission>,
    requests: AtomicUsize,
    /// `false`: a request leaves the permission at `Ask` (the user closed
    /// the prompt).
    grant_on_request: AtomicBool,
    shown: Mutex<Vec<String>>,
    /// While a test holds this lock, `is_focused` waits.
    gate: Mutex<()>,
    /// While `true`, `is_focused` waits ([`RecordingDesktop::hold`]).
    held: AtomicBool,
    /// `true` when a focus check waits for the end of a hold.
    holding: AtomicBool,
}

impl RecordingDesktop {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            focused: AtomicBool::new(false),
            permission: Mutex::new(Permission::Granted),
            requests: AtomicUsize::new(0),
            grant_on_request: AtomicBool::new(true),
            shown: Mutex::new(Vec::new()),
            gate: Mutex::new(()),
            held: AtomicBool::new(false),
            holding: AtomicBool::new(false),
        })
    }

    /// Holds the task of the notifier at its next focus check, until
    /// [`Hold::release`]. The task adds a draft to its desktop window only
    /// after that check, and it takes the next signal only after it, so no
    /// window of a later signal starts in the hold. (The first draft goes
    /// to the window of the phones before the check.) The steps of a test
    /// in the hold thus all come before the end of the window, also when
    /// the store writes of the hub are slow (issue #657).
    fn hold(self: &Arc<Self>) -> Hold {
        self.holding.store(false, Ordering::SeqCst);
        self.held.store(true, Ordering::SeqCst);
        Hold {
            desktop: Arc::clone(self),
            start: Instant::now(),
        }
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

/// A hold of the notifier task ([`RecordingDesktop::hold`]). A drop also
/// ends the hold (for example at a failed assertion).
struct Hold {
    desktop: Arc<RecordingDesktop>,
    start: Instant,
}

impl Hold {
    /// Waits until the notifier task waits in the held focus check, then
    /// ends the hold. The wait proves that the hold caught the first draft:
    /// else no window could start, and the test would prove nothing.
    async fn release(self) {
        while !self.desktop.holding.load(Ordering::SeqCst) {
            assert!(
                self.start.elapsed() < Duration::from_secs(10),
                "the notifier made no focus check in the hold"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            self.start.elapsed() < CALL_LIMIT,
            "the hold took longer than the call limit of the notifier"
        );
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.desktop.held.store(false, Ordering::SeqCst);
    }
}

impl Desktop for RecordingDesktop {
    fn is_focused(&self) -> bool {
        // The notifier runs this in a blocking thread, never in its task.
        while self.held.load(Ordering::SeqCst) {
            self.holding.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1));
        }
        let _gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.focused.load(Ordering::SeqCst)
    }

    fn permission(&self) -> Result<Permission, String> {
        Ok(*self.permission.lock().unwrap())
    }

    fn request_permission(&self) -> Result<Permission, String> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        let mut permission = self.permission.lock().unwrap();
        if *permission == Permission::Ask && self.grant_on_request.load(Ordering::SeqCst) {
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
        call_limit: CALL_LIMIT,
        ..NotifierOptions::default()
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
        Self::start(dir, store, options, false).await
    }

    /// As the core starts: the state of the last run, then (with `recover`)
    /// the recovery of the startup, then the notifier and the hub.
    async fn start(
        dir: tempfile::TempDir,
        store: Store,
        options: NotifierOptions,
        recover: bool,
    ) -> Self {
        let sink = Arc::new(RecordingSink::new());
        let desktop = RecordingDesktop::new();
        let start = StartState::read(&store, options.seed_limit).await;
        let mut writer = store.take_hub_writer().unwrap();
        if recover {
            writer.recover().await.unwrap();
        }
        let (notifier, _task) = Notifier::start(
            Arc::clone(&sink) as Arc<dyn EventSink>,
            store.clone(),
            Arc::clone(&desktop) as Arc<dyn Desktop>,
            start,
            options,
        )
        .await;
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
            full_auto: false,
            name: name.into(),
            brief: "the brief".into(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            base_branch: None,
            settings: RoomSettings::default(),
            agents: vec![agent("impl"), agent("review")],
            moderator: Some(moderator(&agent("impl").provider)),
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
        choices: Vec::new(),
        unsandboxed: false,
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
    // Quiet (after a running member): off by default.
    h.quiet(&room, false).await;
    h.status(&other, MemberState::Running, None).await;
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
    h.status(&other, MemberState::Running, None).await;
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
    // The close and the delete are store writes. On a slow machine they can
    // end after the window (issue #657): the hold starts the window after
    // the delete.
    let hold = h.desktop.hold();
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.hub
        .set_room_state(room.id.clone(), RoomAction::Close)
        .await
        .unwrap();
    h.hub.delete_room(room.id.clone()).await.unwrap();
    hold.release().await;
    // A row that is gone at the read: a member of no room.
    let ghost = MemberId::from("ghost");
    let kept = h.room("kept").await;
    h.approval(&kept, &ghost, "a2", ApprovalState::Open);
    // A room that the store does not have: no `room://deleted` came, so
    // only the read of the room at the end of the window stops the notice
    // (review of PR #658).
    let mut lost = kept.clone();
    lost.id = RoomId::from("no-such-room");
    let member = h.member(&kept, "impl").await;
    h.approval(&lost, &member, "a3", ApprovalState::Open);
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

    // A restart: a new notifier on the same database, with the real
    // recovery of the startup (it sets each agent to `starting`). The
    // stored route is the key, the member is in error and the room is
    // quiet; none of them gives a notice again.
    let other = h.member(&room, "review").await;
    // M5: the room also has a moderator. It is at rest too.
    let lead = h.member(&room, "lead").await;
    h.status(&member, MemberState::Error, Some(Route::ApiKey))
        .await;
    h.status(&other, MemberState::Idle, None).await;
    h.status(&lead, MemberState::Idle, None).await;
    assert!(h.store.room(&room.id).await.unwrap().unwrap().quiet);
    h.notifier.close();
    h.hub.shutdown().await;
    let Harness { dir, store, .. } = h;
    store.close().await;
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let h = Harness::start(dir, store, options(), true).await;
    let settings = NotificationSettings {
        quiet: true,
        ..NotificationSettings::default()
    };
    h.store.set_notification_settings(&settings).await.unwrap();
    // The actors start: `starting`, then the state of each one.
    h.status(&member, MemberState::Starting, Some(Route::ApiKey))
        .await;
    h.status(&other, MemberState::Starting, None).await;
    h.status(&lead, MemberState::Starting, None).await;
    assert!(!h.store.room(&room.id).await.unwrap().unwrap().quiet);
    h.route(&member, Route::ApiKey).await;
    h.status(&other, MemberState::Idle, None).await;
    h.status(&lead, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, Some(Route::ApiKey))
        .await;
    assert!(h.store.room(&room.id).await.unwrap().unwrap().quiet);
    h.approval(&room, &member, "a1", ApprovalState::Closed);
    tokio::time::sleep(WINDOW * 3).await;
    assert!(h.desktop.shown().is_empty(), "{:?}", h.desktop.shown());

    // After it settled, a new failure and new work give notices again.
    h.status(&member, MemberState::Starting, Some(Route::ApiKey))
        .await;
    h.status(&member, MemberState::Error, Some(Route::ApiKey))
        .await;
    h.status(&other, MemberState::Running, None).await;
    h.status(&other, MemberState::Idle, None).await;
    let mut shown = h.notices(2).await;
    shown.sort();
    assert_eq!(
        shown,
        [
            "\"billing\" is quiet",
            "\"billing\": \"impl\" stopped with an error"
        ]
    );
}

#[tokio::test]
async fn a_fact_that_ends_in_the_window_gives_no_notice() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let other = h.member(&room, "review").await;
    // The status changes are store writes: the hold keeps them in the
    // window (issue #657).
    let hold = h.desktop.hold();
    // Two requests; the user answers one in the tray during the window.
    h.approval(&room, &member, "a1", ApprovalState::Open);
    h.approval(&room, &other, "a2", ApprovalState::Open);
    h.approval(&room, &member, "a1", ApprovalState::Allowed);
    // An error that is gone in the window.
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    h.status(&member, MemberState::Starting, None).await;
    hold.release().await;
    assert_eq!(
        h.notices(1).await,
        ["\"billing\": \"review\" needs approval"]
    );
    // Each request answered in the window: no notice.
    h.approval(&room, &member, "a3", ApprovalState::Open);
    h.approval(&room, &member, "a3", ApprovalState::Denied);
    tokio::time::sleep(WINDOW * 3).await;
    assert_eq!(h.desktop.shown().len(), 1);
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
            call_limit: CALL_LIMIT,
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
    // The user can correct it: the kind `invalid` and a sentence.
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert!(
        error.message.starts_with("The OS does not permit"),
        "{error:?}"
    );
    assert!(error.message.contains("notification settings"), "{error:?}");
    assert!(error.message.ends_with('.'), "{error:?}");
    assert!(h.desktop.shown().is_empty());
}

#[tokio::test]
async fn a_prompt_that_the_user_closes_is_asked_only_one_time() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    h.desktop.set_permission(Permission::Ask);
    h.desktop.grant_on_request.store(false, Ordering::SeqCst);
    for id in ["a1", "a2", "a3"] {
        h.approval(&room, &member, id, ApprovalState::Open);
        tokio::time::sleep(WINDOW * 2).await;
    }
    assert!(h.desktop.shown().is_empty());
    let error = send_test_notification_with(&h.core().await)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Invalid);
    assert_eq!(h.desktop.requests.load(Ordering::SeqCst), 1);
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

// ---------------------------------------------------------------------------
// The real core (`Core::start_with` with a notifier).
// ---------------------------------------------------------------------------

/// The M4 "done when" (design-m4 15.4): a request of a `FakeProvider` agent
/// on the Ask preset reaches the desktop as exactly one notice, through the
/// wrap in `Core::start_with`. The shutdown then ends in time (the notifier
/// task ends at `Notices::close`), and the instance lock is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_core_sends_one_approval_notice_and_its_shutdown_ends_in_time() {
    use ai_chatrooms::commands::{create_room_with, get_room_with, post_message_with};
    use ai_chatrooms::drivers::fake::{FakeProvider, FakeScript, FakeStep, FakeTurn};
    use ai_chatrooms::instance::InstanceLock;
    use ai_chatrooms::model::PermissionId;
    use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, CoreConfig};

    const PROVIDER: &str = "fake";
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let (provider, fake) = FakeProvider::new(PROVIDER);
    let prompt = "agent-prompt-of-a.";
    fake.script_for_text(
        prompt,
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                FakeStep::PermissionRequest {
                    id: PermissionId::from("p1"),
                    tool: "Bash".to_owned(),
                    input: serde_json::json!({ "command": format!("cat /home/{MARKER}") }),
                    key: "k".to_owned(),
                    note: None,
                    shell: None,
                },
                FakeStep::Text("done".into()),
            ])],
            ..FakeScript::default()
        },
    );
    let desktop = RecordingDesktop::new();
    let sink = Arc::new(RecordingSink::new());
    let config = CoreConfig::new(
        "test",
        "0",
        &data,
        vec![provider.clone() as Arc<dyn DriverFactory>],
        Arc::clone(&sink) as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
    )
    .with_notifier_options(Arc::clone(&desktop) as Arc<dyn Desktop>, options());
    let core = Core::start_with(config).await.unwrap();
    fake.hold_core_token(core.weak_token());

    let mut spec_agent = agent("a");
    spec_agent.provider = ProviderId::from(PROVIDER);
    spec_agent.prompt = prompt.to_owned();
    spec_agent.permission_preset = PermissionPreset::Ask;
    let spec = NewRoom {
        full_auto: false,
        name: "approvals".to_owned(),
        brief: "The brief.".to_owned(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: vec![spec_agent],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(moderator(&ProviderId::from(PROVIDER))),
    };
    let room = create_room_with(&core, spec).await.unwrap().room.id;
    let state = async || get_room_with(&core, room.clone()).await.unwrap().members[0].state;
    let start = Instant::now();
    while state().await != MemberState::Idle {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the agent is not idle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let draft = MessageDraft {
        to: vec!["a".into()],
        body: format!("Read {MARKER}."),
        kind: None,
        reply_to: None,
        urgent: false,
    };
    post_message_with(&core, room.clone(), draft).await.unwrap();
    while desktop.shown().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(10), "no notice");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The state comes through the machine and a store write of the hub,
    // which nothing orders before the notice (review of PR #658). The
    // request stays open, so the state stays once it came.
    let asked = Instant::now();
    let mut now = state().await;
    while now != MemberState::NeedsApproval && asked.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        now = state().await;
    }
    assert_eq!(now, MemberState::NeedsApproval);
    tokio::time::sleep(WINDOW * 3).await;
    assert_eq!(
        desktop.shown(),
        ["\"approvals\": \"a\" needs approval"],
        "exactly one notice, with no private text"
    );

    let stop = Instant::now();
    tokio::time::timeout(CORE_SHUTDOWN_LIMIT, core.shutdown())
        .await
        .expect("the shutdown returns in its limit");
    assert!(
        stop.elapsed() < CORE_SHUTDOWN_LIMIT / 2,
        "the shutdown took {:?}",
        stop.elapsed()
    );
    // Each step ended in time, so the shutdown freed the instance lock.
    let lock = InstanceLock::acquire(&data).expect("the instance lock is free");
    drop(lock);
    tokio::time::timeout(Duration::from_secs(5), core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
}

/// M5 (`docs/design-m5.md`, section 13.1): each room has a moderator.
fn moderator(provider: &ProviderId) -> ai_chatrooms::model::NewModerator {
    ai_chatrooms::model::NewModerator {
        name: "lead".into(),
        settings: ai_chatrooms::model::ModeratorSettings {
            about: String::new(),
            provider: provider.clone(),
            model: None,
            effort: None,
            prompt: String::new(),
            context_policy: None,
            compact_threshold: None,
        },
    }
}

// ---------------------------------------------------------------------------
// Phone issue 0.2 (`docs/design-phone.md`, section 17): the hook of the
// phones gets each merged notice after the rules of the desktop, but the
// rule about the window in front.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingPhones {
    notices: Mutex<Vec<PhoneNotice>>,
}

impl RecordingPhones {
    fn notices(&self) -> Vec<PhoneNotice> {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl PhoneNotices for RecordingPhones {
    fn notice(&self, notice: &PhoneNotice) {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(notice.clone());
    }
}

impl Harness {
    fn phones(&self) -> Arc<RecordingPhones> {
        let phones = Arc::new(RecordingPhones::default());
        self.notifier
            .set_phone_notices(Some(Arc::clone(&phones) as Arc<dyn PhoneNotices>));
        phones
    }

    /// Waits until the phones have `count` notices, then one more window.
    async fn phone_notices(&self, phones: &RecordingPhones, count: usize) -> Vec<PhoneNotice> {
        let start = Instant::now();
        while phones.notices().len() < count {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "only {:?}",
                phones.notices()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(WINDOW * 2).await;
        let notices = phones.notices();
        for notice in &notices {
            assert!(!notice.text.contains(MARKER), "{notice:?}");
            assert!(!notice.text.contains('/'), "{notice:?}");
        }
        notices
    }
}

#[tokio::test]
async fn the_phones_get_one_merged_notice_with_its_count_also_while_the_window_is_focused() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let other = h.member(&room, "review").await;
    let phones = h.phones();
    h.desktop.focused.store(true, Ordering::SeqCst);
    for (id, who) in [("a1", &member), ("a2", &other), ("a3", &member)] {
        h.approval(&room, who, id, ApprovalState::Open);
    }
    assert_eq!(
        h.phone_notices(&phones, 1).await,
        [PhoneNotice {
            room: room.id.clone(),
            kind: NoticeKind::Approval,
            count: 3,
            text: "\"billing\": 3 approvals wait".into(),
            room_name: "billing".into(),
            member_name: None,
        }]
    );
    // The window has the focus: the desktop shows nothing, as today.
    assert!(h.desktop.shown().is_empty());
}

#[tokio::test]
async fn a_notice_that_the_settings_turn_off_or_that_ends_in_the_window_never_reaches_the_phones() {
    let h = Harness::new().await;
    let room = h.room("billing").await;
    let member = h.member(&room, "impl").await;
    let other = h.member(&room, "review").await;
    let core = h.core().await;
    let mut settings = get_notification_settings_with(&core).await.unwrap();
    settings.approval = false;
    set_notification_settings_with(&core, settings)
        .await
        .unwrap();
    let phones = h.phones();
    // The status changes are store writes: the hold keeps them in the
    // window (issue #657).
    let hold = h.desktop.hold();
    // The switch "approval" is off.
    h.approval(&room, &member, "a1", ApprovalState::Open);
    // The error of "review" ends in the window: "still true" is false.
    h.status(&other, MemberState::Idle, None).await;
    h.status(&other, MemberState::Error, None).await;
    h.status(&other, MemberState::Idle, None).await;
    // The error of "impl" stays, and its switch is on.
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    hold.release().await;
    let notices = h.phone_notices(&phones, 1).await;
    let texts: Vec<&str> = notices.iter().map(|notice| notice.text.as_str()).collect();
    assert_eq!(texts, ["\"billing\": \"impl\" stopped with an error"]);
    // The desktop gets the same notice: the window has no focus.
    assert_eq!(h.desktop.shown(), texts);

    // With no phones, no later notice reaches the old ones.
    h.notifier.set_phone_notices(None);
    h.status(&member, MemberState::Idle, None).await;
    h.status(&member, MemberState::Error, None).await;
    tokio::time::sleep(WINDOW * 3).await;
    assert_eq!(phones.notices().len(), 1);
}

/// Review of PR #559, P1-4: the limit of notices in each window holds for
/// the phones too, with their own count. The window has the focus, so the
/// desktop shows nothing and only the phones count.
#[tokio::test]
async fn the_phones_get_at_most_the_limit_of_notices_in_each_window() {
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
    let phones = h.phones();
    h.desktop.focused.store(true, Ordering::SeqCst);
    for (index, (room, member)) in rooms.iter().enumerate() {
        h.approval(room, member, &format!("a{index}"), ApprovalState::Open);
    }
    // Two notices in the first window; the third comes one window after the
    // first two.
    let start = Instant::now();
    while phones.notices().len() < 2 {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let first = Instant::now();
    assert_eq!(phones.notices().len(), 2);
    while phones.notices().len() < 3 {
        assert!(start.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(first.elapsed() >= window - Duration::from_millis(100));
    assert_eq!(h.phone_notices(&phones, 5).await.len(), 5);
    assert!(h.desktop.shown().is_empty());
}
