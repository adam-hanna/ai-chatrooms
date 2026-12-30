//! Tests of the startup, the recovery and the shutdown of the core (issue
//! #74; `docs/design.md`, section 4.4; PRD 5, "Rules the implementation must
//! keep", "Process cleanup").
//!
//! Each test starts the real core with `Core::start_with` on a temporary
//! directory: the store, the process manager, the hub, the bus on loopback
//! and the supervisor. Most tests run with no watchdog; the signal tests run
//! a child process of this binary with the app binary as its watchdog. The
//! providers are `FakeProvider` values with `ProviderOptions::for_fake_providers`
//! (no login shell, no CLI). A stand-in child is `/bin/sleep`, started by the
//! test itself. No test runs a real agent CLI.

use std::collections::{BTreeMap, HashMap};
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
use ai_chatrooms::state::{
    CORE_SHUTDOWN_LIMIT, Core, CoreConfig, SCRATCH_DIR, SCRATCH_MARKER, STORE_RESERVE,
};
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
/// that time. The guard covers this process only: a child process of the
/// signal tests, or a parallel run of this binary, binds in its own process
/// and can take the free port. The abort test thus proves the stop by a
/// connection that it holds across the abort.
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
        full_auto: false,
        name: format!("room-{}", MemberId::new_v7()),
        brief: String::new(),
        repo_path: repo.to_string_lossy().into_owned(),
        agents: agents
            .iter()
            .map(|(name, provider)| NewAgent {
                about: String::new(),
                name: (*name).to_owned(),
                role: "worker".to_owned(),
                provider: ProviderId::from(*provider),
                model: None,
                effort: None,
                prompt: prompt_of(name),
                is_moderator: false,
                worktree: false,
                permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            })
            .collect(),
        base_branch: None,
        settings: Default::default(),
        // M5 (`docs/design-m5.md`, section 13.1): each room has a moderator.
        // It runs on the provider of the first agent.
        moderator: Some(ai_chatrooms::model::NewModerator {
            name: "moderator".to_owned(),
            settings: ai_chatrooms::model::ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(agents[0].1),
                model: None,
                effort: None,
                prompt: prompt_of("moderator"),
                context_policy: None,
                compact_threshold: None,
            },
        }),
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
        urgent: false,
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

/// The `sleep` program of the system: `/bin/sleep` on Unix.
fn sleep_program() -> PathBuf {
    platform::posix_tool("sleep").expect("the system has a sleep program")
}

/// A stand-in child process in a process group of its own: `/bin/sleep`. It
/// needs a tokio runtime.
fn stand_in() -> (tokio::process::Child, ProcessIdentity) {
    let mut command = tokio::process::Command::new(sleep_program());
    command.arg("60");
    platform::new_process_group(&mut command);
    let child = command.spawn().unwrap();
    let identity = platform::facts(child.id().unwrap()).unwrap().identity();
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
    let mode = platform::mode_of(&scratch).unwrap() & 0o777;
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
    let status = child.wait().await.unwrap();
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
            program: sleep_program(),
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
    use ai_chatrooms::bus_mcp::{BusEndpoints, MemberRef};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let bus = core.bus().unwrap();
    let addr = bus.local_addr();
    // A connection of this core, open across the abort. One valid request
    // first: the bus then keeps it open for `IDLE_LIMIT` (30 s), not for the
    // shorter limits of a connection with no request or a refused one.
    let url = bus
        .issue(&MemberRef {
            member: MemberId::from("held"),
            room: RoomId::from("held"),
        })
        .unwrap();
    // #431: the token works only from the bound process (the test process).
    ai_chatrooms::drivers::fake::bind_test_process(&url).unwrap();
    let path = &url.expose()[url.expose().find("/mcp/").unwrap()..];
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\n\
         accept: application/json, text/event-stream\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut held = tokio::net::TcpStream::connect(addr).await.unwrap();
    held.write_all(request.as_bytes()).await.unwrap();
    read_one_response(&mut held).await;
    // No other test of this process binds a port until the check is done.
    let _no_bind = BIND_GUARD.write().await;
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    assert!(!core.bus().unwrap().is_running());
    // The serve task of this core ended: it closed the held connection
    // before the idle limit, and it owned the listener. This holds whatever
    // process takes the port later.
    let mut buf = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(10), held.read(&mut buf))
        .await
        .expect("the bus of the aborted core keeps its connections");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    // Mostly the old URL now gets no connection. A child process of the
    // signal tests, or a parallel run of this binary, binds in its own
    // process, out of `BIND_GUARD`, and can take the free port.
    if tokio::net::TcpStream::connect(addr).await.is_ok() {
        eprintln!("another process took the free port of the aborted bus");
    }
    core.shutdown().await;
}

/// Reads one HTTP response (its head and a `Content-Length` body) and leaves
/// the connection open.
async fn read_one_response(stream: &mut tokio::net::TcpStream) {
    use tokio::io::AsyncReadExt;
    let mut data = Vec::new();
    let mut buf = [0u8; 1024];
    let head_end = loop {
        if let Some(at) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        let n = tokio::time::timeout(WAIT, stream.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "the bus closed the connection");
        data.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&data[..head_end]).to_ascii_lowercase();
    assert!(!head.contains("connection: close"), "{head}");
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |value| value.trim().parse().unwrap());
    while data.len() < head_end + length {
        let n = tokio::time::timeout(WAIT, stream.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "the bus closed the connection");
        data.extend_from_slice(&buf[..n]);
    }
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

    async fn credential_state(
        &self,
        executable: &Path,
        env: &AgentEnv,
        spawner: &dyn ProcessSpawner,
    ) -> CredentialState {
        self.inner.credential_state(executable, env, spawner).await
    }

    async fn create(
        &self,
        ctx: ai_chatrooms::drivers::DriverContext,
    ) -> ai_chatrooms::drivers::DriverResult<Box<dyn ai_chatrooms::drivers::AgentDriver>> {
        Ok(Box::new(SlowShutdownDriver {
            inner: self.inner.create(ctx).await?,
        }))
    }

    fn capabilities(&self) -> ai_chatrooms::drivers::Capabilities {
        ai_chatrooms::drivers::Capabilities::default()
    }
}

struct SlowShutdownDriver {
    inner: Box<dyn ai_chatrooms::drivers::AgentDriver>,
}

mod slow_driver {
    use super::*;
    use ai_chatrooms::drivers::{
        AgentDriver, Capabilities, Decision, DriverResult, LaunchConfig, ModelList, SessionSummary,
        TurnInput,
    };
    use ai_chatrooms::model::{Effort, PermissionId, PermissionPreset, SessionId, TurnId};

    #[async_trait]
    impl AgentDriver for SlowShutdownDriver {
        fn capabilities(&self) -> Capabilities {
            self.inner.capabilities()
        }
        async fn list_models(&mut self) -> DriverResult<ModelList> {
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
        async fn set_model(
            &mut self,
            model: Option<&str>,
            effort: Option<Effort>,
        ) -> DriverResult<()> {
            self.inner.set_model(model, effort).await
        }
        async fn set_permission_preset(&mut self, preset: PermissionPreset) -> DriverResult<()> {
            self.inner.set_permission_preset(preset).await
        }
        async fn shutdown(&mut self) -> DriverResult<()> {
            std::future::pending::<()>().await;
            Ok(())
        }

        async fn describe_session(
            &mut self,
            _id: &ai_chatrooms::model::SessionId,
        ) -> ai_chatrooms::drivers::DriverResult<ai_chatrooms::drivers::SessionSummary> {
            Err(ai_chatrooms::drivers::DriverError::Unsupported(
                "describe_session",
            ))
        }
    }
}

/// P2-4, P3-1: a driver whose `shutdown` never returns, with supervisor
/// limits above the budget of the core. The core gives the supervisor its
/// time less the reserve, and the store still closes.
///
/// The limit is for the shutdown, not for the last merge of the WAL file: that
/// depends on the disk, and took up to 0.85 s on a Windows runner (issue
/// #488), and the store has 0.2 s. A close that is given up goes on, so the
/// test waits for its end. The report of the shutdown proves that the close
/// started with its reserve, and a shutdown that never starts the close fails
/// here.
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
    let report = core.shutdown().await;
    let took = started.elapsed();
    // Step 1 was given up, and the close of the store still started with its
    // reserve (`docs/design.md`, section 4.4). The half of the reserve is the
    // margin for a slow timer.
    assert!(!report.in_time, "{report:?}");
    assert!(
        report.store_time_left >= STORE_RESERVE / 2,
        "the close of the store started with {:?} left: {report:?}",
        report.store_time_left
    );
    assert!(
        took < CORE_SHUTDOWN_LIMIT + Duration::from_millis(300),
        "the shutdown took {took:?}"
    );
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    h.eventually("the store is closed", async || {
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0)
    })
    .await;
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    drop(core);
    let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    assert_eq!(
        delivery_state(&store, &room.id, seq, &a).await,
        (DeliveryState::Pending, 0)
    );
    store.close().await;
}

/// Set in the child process of the signal tests: the data directory.
const SIGNAL_CHILD: &str = "AICHATROOMS_CORE_SIGNAL_CHILD";
/// Set in the child process of the signal tests: what its exit request does.
const SIGNAL_MODE: &str = "AICHATROOMS_CORE_SIGNAL_MODE";
/// The exit code of a child that got no exit request in [`WAIT`]: the parent
/// failed before its signal. It fails the test.
const CHILD_TIMED_OUT: i32 = 99;

/// What the exit request of the child does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SignalMode {
    /// It runs `Core::shutdown`, as the exit events of Tauri do in the app.
    Graceful,
    /// Nothing: a hung app. The fallbacks of the signal thread end it.
    Hung,
}

impl SignalMode {
    fn name(self) -> &'static str {
        match self {
            Self::Graceful => "graceful",
            Self::Hung => "hung",
        }
    }
}

/// A child process of this binary that runs [`signal_child`]. A drop kills
/// it (only this child, by its identity), so that a failed test leaves no
/// process.
struct SignalChild {
    child: std::process::Child,
    identity: ProcessIdentity,
    lines: std::sync::mpsc::Receiver<String>,
    dir: TempDir,
    /// From the `READY` line.
    room: RoomId,
    seq: i64,
    member: MemberId,
    watchdog: ProcessIdentity,
    sleeper: ProcessIdentity,
}

impl SignalChild {
    fn start(test: &str, mode: SignalMode) -> Self {
        use std::io::BufRead;
        let dir = data_dir();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--test-threads=1", "--nocapture"])
            .env(SIGNAL_CHILD, dir.path())
            .env(SIGNAL_MODE, mode.name())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let identity = platform::facts(child.id()).unwrap().identity();
        let stdout = child.stdout.take().unwrap();
        let (lines_tx, lines) = std::sync::mpsc::channel();
        // The thread ends at the end of the stream: the channel then closes.
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if lines_tx.send(line).is_err() {
                    return;
                }
            }
        });
        let mut started = Self {
            child,
            identity,
            lines,
            dir,
            room: RoomId::from(""),
            seq: 0,
            member: MemberId::from(""),
            watchdog: identity,
            sleeper: identity,
        };
        let ready = loop {
            let line = started
                .lines
                .recv_timeout(WAIT)
                .expect("the child is ready");
            // The harness of the child can print its test name on the line.
            if let Some((_, rest)) = line.split_once("READY ") {
                break rest.to_owned();
            }
        };
        let fields: Vec<&str> = ready.split(' ').collect();
        started.room = RoomId::from(fields[0]);
        started.seq = fields[1].parse().unwrap();
        started.member = MemberId::from(fields[2]);
        started.watchdog = platform::facts(fields[3].parse().unwrap())
            .unwrap()
            .identity();
        started.sleeper = platform::facts(fields[4].parse().unwrap())
            .unwrap()
            .identity();
        started
    }

    /// Waits for a line of the child that contains `text`.
    fn wait_for_line(&self, text: &str) {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|error| panic!("no line {text:?} from the child: {error}"));
            if line.contains(text) {
                return;
            }
        }
    }

    fn signal_term(&self) {
        assert!(platform::signal(&self.identity, platform::Signal::Term));
    }

    /// Waits for the exit of the child. Returns its status and the time of
    /// the exit, from `try_wait`. It does not wait for the end of the output:
    /// on macOS, a process that another test thread spawns at the same time
    /// can inherit the write end of the pipe and keep it open.
    fn wait(&mut self) -> (std::process::ExitStatus, std::time::Instant) {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status, std::time::Instant::now());
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the child did not end"
            );
            std::thread::sleep(RECHECK);
        }
    }

    /// `true` when a line of the child contains `text`. It reads until that
    /// line, the end of the output, or `limit`, whichever comes first.
    fn output_has(&self, text: &str, limit: Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }

    fn assert_gone(identity: &ProcessIdentity, what: &str) {
        let deadline = std::time::Instant::now() + WAIT;
        while platform::check(identity) == IdentityCheck::Same {
            assert!(std::time::Instant::now() < deadline, "{what} is alive");
            std::thread::sleep(RECHECK);
        }
    }
}

impl Drop for SignalChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            platform::signal(&self.identity, platform::Signal::Kill);
            let _ = self.child.wait();
        }
    }
}

/// The data directory and the mode of a child process of the signal tests.
fn signal_child_env() -> Option<(PathBuf, SignalMode)> {
    let dir = std::env::var_os(SIGNAL_CHILD)?;
    let mode = match std::env::var(SIGNAL_MODE).as_deref() {
        Ok("hung") => SignalMode::Hung,
        _ => SignalMode::Graceful,
    };
    Some((PathBuf::from(dir), mode))
}

/// P2-2 of PR #149: `SIGTERM` to an app with an exit request runs
/// `Core::shutdown` (as the exit events of Tauri do in the app), then the
/// process exits with `128 + 15`. The deliveries of the turn go back with no
/// counted attempt, the store closes, and the watchdog ends. The test runs
/// again in a child process of this binary, with the watchdog and the exit
/// hooks of the app, and signals only that child.
#[test]
fn an_exit_signal_runs_the_shutdown_of_the_core() {
    if let Some((dir, mode)) = signal_child_env() {
        signal_child(dir, mode);
        return;
    }
    if !platform::UNIX_PROCESSES {
        eprintln!("skipped: Windows has no SIGTERM");
        return;
    }
    let mut child = SignalChild::start(
        "an_exit_signal_runs_the_shutdown_of_the_core",
        SignalMode::Graceful,
    );
    child.signal_term();
    let (status, _) = child.wait();
    assert_eq!(status.code(), Some(128 + 15), "{status:?}");
    // The child prints the line before its exit.
    assert!(child.output_has("SHUTDOWN DONE", WAIT));
    SignalChild::assert_gone(&child.watchdog, "the watchdog");
    SignalChild::assert_gone(&child.sleeper, "the child of the core");
    let wal = child.dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(
        std::fs::metadata(&wal).map_or(true, |meta| meta.len() == 0),
        "the store is not closed"
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let store = Store::open(&child.dir.path().join(DATABASE_FILE))
            .await
            .unwrap();
        assert_eq!(
            delivery_state(&store, &child.room, child.seq, &child.member).await,
            (DeliveryState::Pending, 0)
        );
        store.close().await;
    });
}

/// Review round 2 of PR #149, P2: a hung app (its exit request does
/// nothing) still ends on one `SIGTERM`: after `GRACEFUL_EXIT_LIMIT` the
/// signal thread stops the children and exits.
#[test]
fn a_hung_app_ends_after_the_limit_of_the_graceful_end() {
    if let Some((dir, mode)) = signal_child_env() {
        signal_child(dir, mode);
        return;
    }
    if !platform::UNIX_PROCESSES {
        eprintln!("skipped: Windows has no SIGTERM");
        return;
    }
    let mut child = SignalChild::start(
        "a_hung_app_ends_after_the_limit_of_the_graceful_end",
        SignalMode::Hung,
    );
    let started = std::time::Instant::now();
    child.signal_term();
    let (status, exited) = child.wait();
    let took = exited - started;
    assert_eq!(status.code(), Some(128 + 15), "{status:?}");
    assert!(
        took >= ai_chatrooms::process::GRACEFUL_EXIT_LIMIT,
        "the hard end came after {took:?}, before the limit"
    );
    assert!(!child.output_has("SHUTDOWN DONE", Duration::from_millis(500)));
    SignalChild::assert_gone(&child.sleeper, "the child of the core");
    SignalChild::assert_gone(&child.watchdog, "the watchdog");
}

/// Review round 2 of PR #149, P2: a second signal during the graceful end
/// gives the hard end at once.
#[test]
fn a_second_signal_ends_a_hung_app_at_once() {
    if let Some((dir, mode)) = signal_child_env() {
        signal_child(dir, mode);
        return;
    }
    if !platform::UNIX_PROCESSES {
        eprintln!("skipped: Windows has no SIGTERM");
        return;
    }
    let mut child = SignalChild::start("a_second_signal_ends_a_hung_app_at_once", SignalMode::Hung);
    let started = std::time::Instant::now();
    child.signal_term();
    // The second signal comes during the graceful end: after the request of
    // the first one ran (and changed nothing).
    child.wait_for_line("EXIT REQUESTED");
    child.signal_term();
    // The time of the exit, not of the end of the output (see `wait`).
    let (status, exited) = child.wait();
    let took = exited - started;
    assert_eq!(status.code(), Some(128 + 15), "{status:?}");
    assert!(
        took < ai_chatrooms::process::GRACEFUL_EXIT_LIMIT,
        "the second signal did not end the app at once ({took:?})"
    );
    SignalChild::assert_gone(&child.sleeper, "the child of the core");
    SignalChild::assert_gone(&child.watchdog, "the watchdog");
}

/// The child of the signal tests: the core of the app with the watchdog and
/// the exit hooks, an agent in a turn, a `/bin/sleep` child of the process
/// manager, and an exit request of `mode`. It exits with
/// [`CHILD_TIMED_OUT`] when no request comes in [`WAIT`].
fn signal_child(dir: PathBuf, mode: SignalMode) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let (exit_tx, exit_rx) = std::sync::mpsc::channel();
        ai_chatrooms::process::set_exit_request(move |code| {
            // The second-signal test sends its second signal after this
            // line, during the graceful end.
            println!("EXIT REQUESTED");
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
        let sleeper = core
            .processes()
            .unwrap()
            .spawn(ChildSpec {
                owner: a.to_string(),
                program: sleep_program(),
                args: vec!["60".into()],
                env: Arc::new(AgentEnv::default()),
                extra_env: Vec::new(),
                cwd: repo.clone(),
                graceful: GracefulSignal::Term,
            })
            .await
            .unwrap();
        let watchdog = core.processes().unwrap().watchdog_pid().unwrap();
        println!(
            "READY {} {seq} {a} {watchdog} {}",
            room.id,
            sleeper.control.pid()
        );
        let request = tokio::task::spawn_blocking(move || exit_rx.recv_timeout(WAIT))
            .await
            .unwrap();
        let Ok(code) = request else {
            std::process::exit(CHILD_TIMED_OUT);
        };
        match mode {
            SignalMode::Graceful => {
                core.shutdown().await;
                println!("SHUTDOWN DONE");
                std::process::exit(code);
            }
            SignalMode::Hung => {
                // A hung app: no shutdown. The signal thread ends it.
                std::thread::sleep(WAIT);
                std::process::exit(CHILD_TIMED_OUT);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Review round 2 of PR #149
// ---------------------------------------------------------------------------

/// A marked scratch root that cannot be deleted is moved aside, and the
/// startup continues; a later start deletes the moved-aside folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_marked_root_that_cannot_be_deleted_is_moved_aside_and_deleted_later() {
    let dir = data_dir();
    let root = dir.path().join(SCRATCH_DIR);
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("launch.json"), "old").unwrap();
    std::fs::write(root.join(SCRATCH_MARKER), "").unwrap();
    platform::set_mode(&locked, 0o500).unwrap();
    // A user that can delete in a 0500 folder (root) cannot test this.
    if std::fs::write(locked.join("probe"), "").is_ok() {
        eprintln!("this user can write in a 0500 folder: the test does not apply");
        platform::set_mode(&locked, 0o700).unwrap();
        return;
    }
    let old_folders = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&format!("{SCRATCH_DIR}.old-"))
            })
            .collect()
    };
    let h = Harness::new(dir.path());
    let core = h.start().await;
    // The new root holds only its marker; the old one is aside, whole.
    let entries: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, [SCRATCH_MARKER]);
    let aside = old_folders(dir.path());
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert!(aside[0].join("locked").join("launch.json").is_file());
    shut_down(&core, &h).await;
    drop(core);

    // The folder can be deleted now: the next start deletes it.
    platform::set_mode(&aside[0].join("locked"), 0o700).unwrap();
    let h = Harness::new(dir.path());
    let core = h.start().await;
    assert!(old_folders(dir.path()).is_empty());
    shut_down(&core, &h).await;
}

/// A watchdog that does not start gives the UI a fixed text: the path of the
/// app can name the account.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_watchdog_start_gives_a_fixed_text_with_no_path() {
    let dir = data_dir();
    let h = Harness::new(dir.path());
    let missing = dir.path().join("no-such-app");
    let error = Core::start_with(h.config().with_watchdog(missing.clone()))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("the watchdog process did not start; the log has the reason"),
        "{error}"
    );
    assert!(!error.contains("no-such-app"), "{error}");
}

/// Review round 1 of PR #162, P2: the later-start delete takes only marked
/// folders. An unmarked `scratch.old-x` folder stays with its file, and a
/// link `scratch.old-y` to a marked folder out of the data directory does not
/// lead to a delete of that folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unmarked_or_linked_old_scratch_folder_stays() {
    let dir = data_dir();
    let unmarked = dir.path().join(format!("{SCRATCH_DIR}.old-x"));
    std::fs::create_dir_all(&unmarked).unwrap();
    std::fs::write(unmarked.join("keep.txt"), "user data").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("marked");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join(SCRATCH_MARKER), "").unwrap();
    std::fs::write(target.join("keep.txt"), "user data").unwrap();
    let link = dir.path().join(format!("{SCRATCH_DIR}.old-y"));
    if !platform::symlink_if_possible(&target, &link).unwrap() {
        eprintln!("skipped: this Windows cannot make a symbolic link");
        return;
    }

    let h = Harness::new(dir.path());
    let core = h.start().await;
    assert!(unmarked.join("keep.txt").is_file());
    assert!(target.join("keep.txt").is_file());
    assert!(target.join(SCRATCH_MARKER).is_file());
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    shut_down(&core, &h).await;
}
