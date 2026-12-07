//! Tests of the startup, the recovery and the shutdown of the core (issue
//! #74; `docs/design.md`, section 4.4; PRD 5, "Rules the implementation must
//! keep", "Process cleanup").
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the process manager (no watchdog: a test binary
//! cannot run as it), the hub, the bus on loopback and the supervisor. The
//! providers are `FakeProvider` values with `ProviderOptions::for_fake_providers`
//! (no login shell, no CLI). A stand-in child is `/bin/sleep`, started by the
//! test itself. No test runs a real agent CLI.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::bus_mcp::tools::hub_error;
use ai_chatrooms::bus_mcp::{BusServer, MemberRef, ToolError, ToolOutcome};
use ai_chatrooms::cli_env::{AgentEnv, ProviderOptions};
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeCall, FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::drivers::{BusUrl, CredentialState, DriverFactory};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubError, PostOrigin};
use ai_chatrooms::model::{
    DeliveryState, MemberErrorKind, MemberId, MemberState, MessageDraft, NewAgent, NewRoom,
    ProviderId, Room, RoomId, TurnState,
};
use ai_chatrooms::process::platform::{self, IdentityCheck, ProcessIdentity};
use ai_chatrooms::process::sweep::marker_for;
use ai_chatrooms::process::{ChildSpec, GracefulSignal, ProcessSpawner};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR, SCRATCH_MARKER};
use ai_chatrooms::store::{DATABASE_FILE, Store};
use async_trait::async_trait;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::watch;

/// The longest real time that a test waits for one condition.
const WAIT: Duration = Duration::from_secs(30);
/// The longest real time between two checks of a condition that no event
/// signals.
const RECHECK: Duration = Duration::from_millis(25);
const FAKE: &str = "fake";

/// Each start of a core binds a free port for its bus. The abort test holds
/// the write side while it checks that the port of an aborted bus gets no
/// connection, so that no other test of this binary takes the free port in
/// that time.
static BIND_GUARD: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// An event sink that bumps a counter at each event.
struct Sink {
    events: Mutex<Vec<UiEvent>>,
    progress: watch::Sender<u64>,
}

impl EventSink for Sink {
    fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push(event);
        self.progress
            .send_modify(|count| *count = count.wrapping_add(1));
    }
}

/// The bus of the fake agents: the tool logic of the real bus server.
#[derive(Default)]
struct Bus {
    server: Mutex<Option<Arc<BusServer>>>,
}

#[async_trait]
impl FakeBus for Bus {
    async fn call(&self, url: &BusUrl, tool: &str, args: serde_json::Value) -> ToolOutcome {
        let server = self.server.lock().unwrap().clone();
        let Some(server) = server else {
            return Err(ToolError::new("no bus"));
        };
        let Some(member) = server.resolve(url) else {
            return Err(ToolError::new("unknown token"));
        };
        server.call(&member, tool, args).await
    }
}

/// One data directory and the fakes of one start of the core.
struct Harness {
    dir: PathBuf,
    sink: Arc<Sink>,
    fake: FakeControl,
    provider: Arc<FakeProvider>,
    bus: Arc<Bus>,
}

fn prompt_of(name: &str) -> String {
    format!("prompt-of-agent-{name}.")
}

impl Harness {
    fn new(dir: &Path) -> Self {
        let (provider, fake) = FakeProvider::new(FAKE);
        let bus = Arc::new(Bus::default());
        fake.bus(bus.clone());
        Self {
            dir: dir.to_path_buf(),
            sink: Arc::new(Sink {
                events: Mutex::new(Vec::new()),
                progress: watch::Sender::new(0),
            }),
            fake,
            provider,
            bus,
        }
    }

    fn script(&self, name: &str, script: FakeScript) {
        self.fake.script_for_text(&prompt_of(name), script);
    }

    fn config(&self) -> CoreConfig {
        CoreConfig::new(
            "test",
            "0",
            &self.dir,
            vec![self.provider.clone() as Arc<dyn DriverFactory>],
            self.sink.clone() as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
        )
    }

    async fn start(&self) -> Core {
        self.start_config(self.config()).await
    }

    async fn start_config(&self, config: CoreConfig) -> Core {
        let bind = BIND_GUARD.read().await;
        let core = Core::start_with(config).await.unwrap();
        drop(bind);
        self.fake.hold_core_token(core.weak_token());
        *self.bus.server.lock().unwrap() = core.bus().cloned();
        core
    }

    /// Waits until `check` is true. Each event of the core checks it again,
    /// and at the latest after [`RECHECK`].
    async fn eventually(&self, what: &str, mut check: impl AsyncFnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let mut progress = self.sink.progress.subscribe();
            if check().await {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no progress while the test waits for: {what}"
            );
            let _ = tokio::time::timeout(RECHECK, progress.changed()).await;
        }
    }
}

async fn room(
    core: &Core,
    repo: &Path,
    agents: &[(&str, &str)],
) -> (Room, HashMap<String, MemberId>) {
    let spec = NewRoom {
        name: format!("room-{}", MemberId::new_v7()),
        brief: String::new(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: agents
            .iter()
            .map(|(name, provider)| NewAgent {
                name: (*name).to_owned(),
                role: "worker".to_owned(),
                provider: ProviderId::from(*provider),
                model: None,
                effort: None,
                prompt: prompt_of(name),
            })
            .collect(),
    };
    let snapshot = core.hub().create_room(spec).await.unwrap();
    let ids = snapshot
        .members
        .iter()
        .map(|member| (member.name.clone(), member.id.clone()))
        .collect();
    let room = core.store().room(&snapshot.room.id).await.unwrap().unwrap();
    (room, ids)
}

async fn post(core: &Core, room: &RoomId, to: &str, body: &str) -> i64 {
    let draft = MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
    };
    core.hub()
        .post(PostOrigin::Human { room: room.clone() }, draft)
        .await
        .unwrap()
        .seq
}

async fn delivery_state(
    store: &Store,
    room: &RoomId,
    seq: i64,
    member: &MemberId,
) -> (DeliveryState, u32) {
    let delivery = store
        .deliveries(room, seq)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery.recipient == *member)
        .unwrap();
    (delivery.state, delivery.attempts)
}

async fn state_of(store: &Store, member: &MemberId) -> MemberState {
    store.member(member).await.unwrap().unwrap().status.state
}

fn waiting_turn() -> FakeScript {
    FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::Wait("never".into())])],
        ..FakeScript::default()
    }
}

fn repo(dir: &Path) -> PathBuf {
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    repo
}

fn data_dir() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// Shuts the core down within its limit, and checks that the fake left no
/// task and saw no break of the driver contract.
async fn shut_down(core: &Core, harness: &Harness) {
    tokio::time::timeout(
        CORE_SHUTDOWN_LIMIT + Duration::from_secs(1),
        core.shutdown(),
    )
    .await
    .expect("shutdown returns in its limit");
    tokio::time::timeout(WAIT, core.abort())
        .await
        .expect("no task of the core is left after the shutdown");
    assert_eq!(harness.fake.live_tasks(), 0);
    assert_eq!(harness.fake.violations(), Vec::<String>::new());
}

/// A stand-in child process in a process group of its own: `/bin/sleep`.
fn stand_in() -> (std::process::Child, ProcessIdentity) {
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .unwrap();
    let identity = platform::facts(child.id()).unwrap().identity();
    (child, identity)
}

/// Waits until the process is gone (a zombie counts as gone).
async fn wait_gone(identity: &ProcessIdentity) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while platform::check(identity) == IdentityCheck::Same {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process is alive"
        );
        tokio::time::sleep(RECHECK).await;
    }
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_first_start_makes_the_database_the_bus_and_a_private_empty_scratch_root() {
    let dir = data_dir();
    // Leftovers of an earlier core in its marked scratch root.
    let old = dir.path().join(SCRATCH_DIR).join("member-of-an-old-core");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("instructions.txt"), "old").unwrap();
    std::fs::write(dir.path().join(SCRATCH_DIR).join(SCRATCH_MARKER), "").unwrap();
    let h = Harness::new(dir.path());
    let core = h.start().await;
    assert!(dir.path().join(DATABASE_FILE).is_file());
    // The bus listens on loopback and accepts a connection.
    let addr = core.bus().unwrap().local_addr();
    assert!(addr.ip().is_loopback(), "{addr}");
    tokio::net::TcpStream::connect(addr).await.unwrap();
    // The scratch root: mode 0700, and empty but for its marker.
    let scratch = dir.path().join(SCRATCH_DIR);
    let mode = std::fs::metadata(&scratch).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    let entries: Vec<_> = std::fs::read_dir(&scratch)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [SCRATCH_MARKER]);
    assert_eq!(core.providers().statuses().len(), 1);
    shut_down(&core, &h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relative_data_directory_is_refused() {
    let (provider, _fake) = FakeProvider::new(FAKE);
    let sink = Arc::new(Sink {
        events: Mutex::new(Vec::new()),
        progress: watch::Sender::new(0),
    });
    let config = CoreConfig::new(
        "test",
        "0",
        "relative/dir",
        vec![provider as Arc<dyn DriverFactory>],
        sink as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[]),
    );
    let error = Core::start_with(config).await.unwrap_err();
    assert!(error.to_string().contains("absolute"), "{error}");
}

/// `core://ready` comes after the actors run: when `start_with` returns,
/// the manager has started one actor for each agent of the database. Each
/// actor holds a clone of the context of the supervisor, with the provider
/// service, so the count of its clones shows the actors with no command to
/// the manager (review round 1 of PR #149, P2-1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_actors_run_when_the_start_returns() {
    const AGENTS: usize = 20;
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    let core = h.start().await;
    let names: Vec<String> = (0..AGENTS).map(|index| format!("agent{index}")).collect();
    let mut ids = Vec::new();
    for half in names.chunks(AGENTS / 2) {
        let agents: Vec<(&str, &str)> = half.iter().map(|name| (name.as_str(), FAKE)).collect();
        let (_, room_ids) = room(&core, &repo, &agents).await;
        ids.extend(half.iter().map(|name| room_ids[name].clone()));
    }
    let store = core.store().clone();
    for id in &ids {
        h.eventually("idle", async || {
            state_of(&store, id).await == MemberState::Idle
        })
        .await;
    }
    drop(store);
    shut_down(&core, &h).await;

    let h = Harness::new(dir.path());
    let core = h.start().await;
    // The core, the context of the manager, and one context for each actor.
    let clones = Arc::strong_count(core.providers());
    assert!(
        clones >= 2 + AGENTS,
        "{clones} clones: an actor does not run"
    );
    shut_down(&core, &h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_that_is_not_found_does_not_stop_the_startup() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    let core = h.start().await;
    let (_, ids) = room(&core, &repo, &[("a", "missing")]).await;
    let a = ids["a"].clone();
    let store = core.store().clone();
    h.eventually("a is in error", async || {
        state_of(&store, &a).await == MemberState::Error
    })
    .await;
    let error = store
        .member(&a)
        .await
        .unwrap()
        .unwrap()
        .status
        .error
        .unwrap();
    assert_eq!(error.kind, MemberErrorKind::ProviderNotFound);
    shut_down(&core, &h).await;
}

// ---------------------------------------------------------------------------
// Recovery
// ---------------------------------------------------------------------------

/// A kill in a turn, then a start: recovery resets the delivery and closes
/// the turn before any claim, and the agent resumes its session and gets
/// the delivery again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_resets_the_turn_before_a_claim_and_the_agent_resumes_with_it() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    h.script("a", waiting_turn());
    let core = h.start().await;
    let (room, ids) = room(&core, &repo, &[("a", FAKE)]).await;
    let a = ids["a"].clone();
    let store = core.store().clone();
    h.eventually("a is idle", async || {
        state_of(&store, &a).await == MemberState::Idle
    })
    .await;
    let session = store
        .supervisor()
        .open_session_of(&a)
        .await
        .unwrap()
        .unwrap();
    let seq = post(&core, &room.id, "a", "killed in its turn").await;
    h.eventually("the turn runs", async || {
        store
            .supervisor()
            .turns_of(&a)
            .await
            .unwrap()
            .iter()
            .any(|turn| turn.state == TurnState::Running)
    })
    .await;
    // The test equivalent of a kill: no shutdown step runs.
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    drop(store);
    drop(core);

    // The next start. The provider needs a login, so no actor can claim:
    // the store shows the state of the recovery itself.
    let h = Harness::new(dir.path());
    h.fake.set_credential_state(CredentialState::LoginNeeded);
    h.script(
        "a",
        FakeScript {
            turns: vec![FakeTurn::new(vec![FakeStep::Wait("hold".into())])],
            ..FakeScript::default()
        },
    );
    let core = h.start().await;
    let store = core.store().clone();
    assert_eq!(
        delivery_state(&store, &room.id, seq, &a).await,
        (DeliveryState::Pending, 1)
    );
    let turns = store.supervisor().turns_of(&a).await.unwrap();
    assert!(
        turns.iter().all(|turn| turn.state != TurnState::Running),
        "{turns:?}"
    );
    assert_eq!(turns.last().unwrap().state, TurnState::Interrupted);
    h.eventually("a needs a login", async || {
        state_of(&store, &a).await == MemberState::Error
    })
    .await;

    // The login is done: Retry resumes the session, and the turn carries the
    // delivery that the recovery reset.
    h.fake.set_credential_state(CredentialState::Subscription);
    core.supervisors().retry(a.clone()).await.unwrap();
    // The claim comes before the prompt: wait for the prompt itself.
    h.eventually("the turn of the delivery", async || {
        h.fake.calls(&a).iter().any(
            |call| matches!(call, FakeCall::Prompt(text) if text.contains("killed in its turn")),
        )
    })
    .await;
    assert_eq!(
        delivery_state(&store, &room.id, seq, &a).await,
        (DeliveryState::InTurn, 1)
    );
    let calls = h.fake.calls(&a);
    assert_eq!(
        calls[0],
        FakeCall::Resume(session.vendor.clone()),
        "{calls:?}"
    );
    h.fake.release("hold");
    h.eventually("the delivery is done", async || {
        delivery_state(&store, &room.id, seq, &a).await.0 == DeliveryState::Done
    })
    .await;
    shut_down(&core, &h).await;
}

/// A child of a dead core (a row with no `ended_at`) dies at the start,
/// before any agent starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_startup_sweep_kills_a_child_of_a_dead_core() {
    let dir = data_dir();
    let (mut child, identity) = stand_in();
    {
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let log = store.process_log();
        // The core of the row: this pid with another start time, a core that
        // is gone.
        let dead_core = ProcessIdentity {
            pid: std::process::id(),
            started_at_us: 1,
        };
        let id = log
            .record_spawning("a-member", &marker_for(&dead_core, "f00d"))
            .await
            .unwrap();
        log.record_started(
            &id,
            identity.pid,
            identity.pid,
            identity.started_at_us,
            "/bin/sleep",
        )
        .await
        .unwrap();
        store.close().await;
    }
    let h = Harness::new(dir.path());
    let core = h.start().await;
    // The sweep ran in the start: the stand-in is gone.
    let status = tokio::task::spawn_blocking(move || child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!status.success(), "{status:?}");
    let rows = core.store().process_log().open_children().await.unwrap();
    assert!(rows.is_empty(), "the swept row has ended_at");
    shut_down(&core, &h).await;
}

// ---------------------------------------------------------------------------
// Shutdown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_in_a_turn_is_quick_returns_the_deliveries_and_the_room_continues() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    h.script("a", waiting_turn());
    let core = h.start().await;
    let (room, ids) = room(&core, &repo, &[("a", FAKE), ("b", FAKE)]).await;
    let (a, b) = (ids["a"].clone(), ids["b"].clone());
    let store = core.store().clone();
    for member in [&a, &b] {
        h.eventually("idle", async || {
            state_of(&store, member).await == MemberState::Idle
        })
        .await;
    }
    let seq = post(&core, &room.id, "a", "long work").await;
    let done = post(&core, &room.id, "b", "quick work").await;
    h.eventually("the turn of a runs", async || {
        delivery_state(&store, &room.id, seq, &a).await.0 == DeliveryState::InTurn
    })
    .await;
    h.eventually("b is done", async || {
        delivery_state(&store, &room.id, done, &b).await.0 == DeliveryState::Done
    })
    .await;
    // A child process of the core that is still alive at the shutdown.
    let child = core
        .processes()
        .unwrap()
        .spawn(ChildSpec {
            owner: a.to_string(),
            program: "/bin/sleep".into(),
            args: vec!["60".into()],
            env: Arc::new(AgentEnv::default()),
            extra_env: Vec::new(),
            cwd: repo.clone(),
            graceful: GracefulSignal::Term,
        })
        .await
        .unwrap();
    let child_identity = platform::facts(child.control.pid()).unwrap().identity();
    drop(store);

    let started = std::time::Instant::now();
    core.shutdown().await;
    let took = started.elapsed();
    assert!(took < CORE_SHUTDOWN_LIMIT, "the shutdown took {took:?}");
    // A second call returns at once.
    core.shutdown().await;
    wait_gone(&child_identity).await;
    assert_eq!(h.fake.calls(&a).last(), Some(&FakeCall::Shutdown));
    // The store is closed: SQLite merged the WAL file.
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0),
        "the WAL file is not merged"
    );
    shut_down(&core, &h).await;
    drop(child);
    drop(core);

    // The deliveries of the turn are `pending`, with the attempts unchanged.
    {
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        assert_eq!(
            delivery_state(&store, &room.id, seq, &a).await,
            (DeliveryState::Pending, 0)
        );
        store.close().await;
    }

    // A new start on the same directory: the room continues.
    let h = Harness::new(dir.path());
    let core = h.start().await;
    let store = core.store().clone();
    let later = post(&core, &room.id, "b", "after the restart").await;
    h.eventually("each delivery is done", async || {
        let mut all = Vec::new();
        for message in store.messages(&room.id, Some(0), 100, None).await.unwrap() {
            all.extend(store.deliveries(&room.id, message.seq).await.unwrap());
        }
        all.len() == 3
            && all
                .iter()
                .all(|delivery| delivery.state == DeliveryState::Done)
    })
    .await;
    let messages = store.messages(&room.id, Some(0), 100, None).await.unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.seq)
            .collect::<Vec<_>>(),
        [seq, done, later]
    );
    drop(store);
    shut_down(&core, &h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_two_times_does_not_panic() {
    let dir = data_dir();
    let h = Harness::new(dir.path());
    let core = h.start().await;
    tokio::join!(core.shutdown(), core.shutdown());
    core.shutdown().await;
    shut_down(&core, &h).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_abort_the_old_bus_url_gets_no_connection() {
    let dir = data_dir();
    let h = Harness::new(dir.path());
    let core = h.start().await;
    let addr = core.bus().unwrap().local_addr();
    tokio::net::TcpStream::connect(addr).await.unwrap();
    // No other test binds a port until the check is done.
    let _no_bind = BIND_GUARD.write().await;
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    assert!(!core.bus().unwrap().is_running());
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    core.shutdown().await;
}

/// PR #98: a `send` with the token of a removed member reaches the hub, and
/// the hub refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_hub_refuses_a_send_of_a_removed_member() {
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    let core = h.start().await;
    let (room, ids) = room(&core, &repo, &[("a", FAKE), ("b", FAKE)]).await;
    let a = ids["a"].clone();
    // M1 has no command that removes a member: mark it in the database.
    {
        use sqlx::ConnectOptions;
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(dir.path().join(DATABASE_FILE))
            .connect()
            .await
            .unwrap();
        sqlx::query("UPDATE members SET removed_at = 1 WHERE id = ?")
            .bind(a.as_str())
            .execute(&mut conn)
            .await
            .unwrap();
    }
    let member = MemberRef {
        member: a.clone(),
        room: room.id.clone(),
    };
    let outcome = core
        .bus()
        .unwrap()
        .call(
            &member,
            "send",
            json!({"to": ["b"], "body": "from a removed member"}),
        )
        .await;
    assert_eq!(
        outcome,
        Err(hub_error(&HubError::MemberNotFound(a.clone()))),
        "the hub refuses the sender"
    );
    let messages = core
        .store()
        .messages(&room.id, Some(0), 100, None)
        .await
        .unwrap();
    assert!(messages.is_empty(), "no message is committed");
    shut_down(&core, &h).await;
}

// ---------------------------------------------------------------------------
// Review round 1 of PR #149
// ---------------------------------------------------------------------------

/// P2-5, P2-3, P3-3: a folder named like the scratch root that the app did
/// not make stops the startup. The error names it, the folder stays, and the
/// failed step closes the store (the WAL file is merged).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scratch_folder_that_the_app_did_not_make_is_never_deleted() {
    let dir = data_dir();
    let foreign = dir.path().join(SCRATCH_DIR);
    std::fs::create_dir_all(foreign.join("work")).unwrap();
    std::fs::write(foreign.join("work").join("notes.txt"), "keep me").unwrap();
    let h = Harness::new(dir.path());
    let error = Core::start_with(h.config()).await.unwrap_err().to_string();
    assert!(error.contains(SCRATCH_MARKER), "{error}");
    assert!(error.contains(SCRATCH_DIR), "{error}");
    // The folder and its file stay.
    assert_eq!(
        std::fs::read_to_string(foreign.join("work").join("notes.txt")).unwrap(),
        "keep me"
    );
    // The store is closed: the WAL file is merged, and a new store opens and
    // gives the writer of the hub.
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0),
        "the store is not closed"
    );
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    store.take_hub_writer().unwrap();
    store.close().await;
}

/// A driver over a fake driver whose `shutdown` never returns.
struct SlowShutdownFactory {
    inner: Arc<FakeProvider>,
}

#[async_trait]
impl DriverFactory for SlowShutdownFactory {
    fn descriptor(&self) -> &ai_chatrooms::drivers::ProviderDescriptor {
        self.inner.descriptor()
    }

    async fn credential_state(&self, executable: &Path, env: &AgentEnv) -> CredentialState {
        self.inner.credential_state(executable, env).await
    }

    async fn create(
        &self,
        ctx: ai_chatrooms::drivers::DriverContext,
    ) -> ai_chatrooms::drivers::DriverResult<Box<dyn ai_chatrooms::drivers::AgentDriver>> {
        Ok(Box::new(SlowShutdownDriver {
            inner: self.inner.create(ctx).await?,
        }))
    }
}

struct SlowShutdownDriver {
    inner: Box<dyn ai_chatrooms::drivers::AgentDriver>,
}

mod slow_driver {
    use super::*;
    use ai_chatrooms::drivers::{
        AgentDriver, Capabilities, Decision, DriverResult, LaunchConfig, ModelInfo, SessionSummary,
        TurnInput,
    };
    use ai_chatrooms::model::{Effort, PermissionId, PermissionPreset, SessionId, TurnId};

    #[async_trait]
    impl AgentDriver for SlowShutdownDriver {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        async fn list_models(&mut self) -> DriverResult<Vec<ModelInfo>> {
            self.inner.list_models().await
        }
        async fn start(&mut self, cfg: &LaunchConfig) -> DriverResult<SessionId> {
            self.inner.start(cfg).await
        }
        async fn resume(&mut self, cfg: &LaunchConfig, id: &SessionId) -> DriverResult<()> {
            self.inner.resume(cfg, id).await
        }
        async fn list_sessions(&mut self, cwd: &Path) -> DriverResult<Vec<SessionSummary>> {
            self.inner.list_sessions(cwd).await
        }
        async fn prompt(&mut self, input: TurnInput) -> DriverResult<TurnId> {
            self.inner.prompt(input).await
        }
        async fn steer(&mut self, input: TurnInput) -> DriverResult<()> {
            self.inner.steer(input).await
        }
        async fn interrupt(&mut self) -> DriverResult<()> {
            self.inner.interrupt().await
        }
        async fn compact(&mut self, keep: Option<String>) -> DriverResult<()> {
            self.inner.compact(keep).await
        }
        async fn answer_permission(&mut self, id: PermissionId, d: Decision) -> DriverResult<()> {
            self.inner.answer_permission(id, d).await
        }
        async fn set_model(&mut self, model: &str, effort: Effort) -> DriverResult<()> {
            self.inner.set_model(model, effort).await
        }
        async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
            self.inner.set_permission_preset(preset).await
        }
        async fn shutdown(&mut self) -> DriverResult<()> {
            std::future::pending::<()>().await;
            Ok(())
        }
    }
}

/// P2-4, P3-1: a driver whose `shutdown` never returns, with supervisor
/// limits above the budget of the core. The core gives the supervisor its
/// time less the reserve, and the store still closes in the 5 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_driver_shutdown_keeps_the_limit_and_the_store_closes() {
    use ai_chatrooms::supervisor::actor::{Limits, TokioClock};
    use ai_chatrooms::supervisor::manager::SupervisorOptions;
    let dir = data_dir();
    let repo = repo(dir.path());
    let h = Harness::new(dir.path());
    h.script("a", waiting_turn());
    let factory = Arc::new(SlowShutdownFactory {
        inner: Arc::clone(&h.provider),
    });
    let mut config = CoreConfig::new(
        "test",
        "0",
        dir.path(),
        vec![factory as Arc<dyn DriverFactory>],
        h.sink.clone() as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
    );
    let limits = Limits {
        shutdown: Duration::from_secs(20),
        driver_shutdown: Duration::from_secs(20),
        ..Limits::default()
    };
    config = config.with_supervisor(SupervisorOptions::new(Arc::new(TokioClock::new()), limits));
    let core = h.start_config(config).await;
    let (room, ids) = room(&core, &repo, &[("a", FAKE)]).await;
    let a = ids["a"].clone();
    let store = core.store().clone();
    h.eventually("a is idle", async || {
        state_of(&store, &a).await == MemberState::Idle
    })
    .await;
    let seq = post(&core, &room.id, "a", "work").await;
    h.eventually("the turn runs", async || {
        delivery_state(&store, &room.id, seq, &a).await.0 == DeliveryState::InTurn
    })
    .await;
    drop(store);
    let started = std::time::Instant::now();
    core.shutdown().await;
    let took = started.elapsed();
    assert!(
        took < CORE_SHUTDOWN_LIMIT + Duration::from_millis(300),
        "the shutdown took {took:?}"
    );
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0),
        "the store did not close in the limit"
    );
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    drop(core);
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    assert_eq!(
        delivery_state(&store, &room.id, seq, &a).await,
        (DeliveryState::Pending, 0)
    );
    store.close().await;
}

/// Set in the child process of the signal test: the data directory.
const SIGNAL_CHILD: &str = "AICHATROOMS_CORE_SIGNAL_CHILD";

/// P2-2: `SIGTERM` to an app with an exit request runs `Core::shutdown` (as
/// the exit events of Tauri do in the app), then the process exits with
/// `128 + 15`. The deliveries of the turn go back with no counted attempt,
/// the store closes, and the watchdog ends. The test runs again in a child
/// process of this binary, with the watchdog and the exit hooks of the app,
/// and signals only that child.
#[test]
fn an_exit_signal_runs_the_shutdown_of_the_core() {
    if let Some(dir) = std::env::var_os(SIGNAL_CHILD) {
        signal_child(PathBuf::from(dir));
        return;
    }
    use std::io::BufRead;
    let dir = data_dir();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "an_exit_signal_runs_the_shutdown_of_the_core",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(SIGNAL_CHILD, dir.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (lines_tx, lines_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { return };
            if lines_tx.send(line).is_err() {
                return;
            }
        }
    });
    let ready = loop {
        let line = lines_rx.recv_timeout(WAIT).expect("the child is ready");
        // The harness of the child can print its test name on the same line.
        if let Some((_, rest)) = line.split_once("READY ") {
            break rest.to_owned();
        }
    };
    let fields: Vec<&str> = ready.split(' ').collect();
    let (room, seq, member, watchdog) = (
        RoomId::from(fields[0]),
        fields[1].parse::<i64>().unwrap(),
        MemberId::from(fields[2]),
        fields[3].parse::<u32>().unwrap(),
    );
    let watchdog = platform::facts(watchdog).unwrap().identity();
    let target = platform::facts(child.id()).unwrap().identity();
    assert!(platform::signal(&target, platform::Signal::Term));
    let deadline = std::time::Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the child did not end"
        );
        std::thread::sleep(RECHECK);
    };
    assert_eq!(status.code(), Some(128 + 15), "{status:?}");
    let rest: Vec<String> = lines_rx.try_iter().collect();
    assert!(
        rest.iter().any(|line| line.contains("SHUTDOWN DONE")),
        "{rest:?}"
    );
    // The watchdog ends when the core ends.
    let deadline = std::time::Instant::now() + WAIT;
    while platform::check(&watchdog) == IdentityCheck::Same {
        assert!(
            std::time::Instant::now() < deadline,
            "the watchdog is alive"
        );
        std::thread::sleep(RECHECK);
    }
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0),
        "the store is not closed"
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        assert_eq!(
            delivery_state(&store, &room, seq, &member).await,
            (DeliveryState::Pending, 0)
        );
        store.close().await;
    });
}

/// The child of [`an_exit_signal_runs_the_shutdown_of_the_core`]: the core
/// of the app with the watchdog and the exit hooks, an agent in a turn, and
/// an exit request that runs `Core::shutdown` as `lib.rs` does.
fn signal_child(dir: PathBuf) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let (exit_tx, exit_rx) = std::sync::mpsc::channel();
        ai_chatrooms::process::set_exit_request(move |code| {
            let _ = exit_tx.send(code);
        });
        let repo = repo(&dir);
        let h = Harness::new(&dir);
        h.script("a", waiting_turn());
        let app = PathBuf::from(env!("CARGO_BIN_EXE_ai-chatrooms"));
        let core = h.start_config(h.config().with_watchdog(app)).await;
        let (room, ids) = room(&core, &repo, &[("a", FAKE)]).await;
        let a = ids["a"].clone();
        let store = core.store().clone();
        h.eventually("a is idle", async || {
            state_of(&store, &a).await == MemberState::Idle
        })
        .await;
        let seq = post(&core, &room.id, "a", "work").await;
        h.eventually("the turn runs", async || {
            delivery_state(&store, &room.id, seq, &a).await.0 == DeliveryState::InTurn
        })
        .await;
        drop(store);
        let watchdog = core.processes().unwrap().watchdog_pid().unwrap();
        println!("READY {} {seq} {a} {watchdog}", room.id);
        let code = tokio::task::spawn_blocking(move || exit_rx.recv().unwrap())
            .await
            .unwrap();
        core.shutdown().await;
        println!("SHUTDOWN DONE");
        std::process::exit(code);
    });
}
