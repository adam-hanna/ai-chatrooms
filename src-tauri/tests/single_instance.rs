//! Tests of the single-instance guard (issue #78; `instance.rs`).
//!
//! One copy of the app for each data directory: a second core on the same
//! directory stops before the store opens and before the sweep, so it
//! changes nothing of the first copy. The lock is an OS lock on an open
//! file, so it ends with the process, also at `SIGKILL`. Each test uses a
//! temporary directory and `FakeProvider` values; the kill test signals only
//! its own child process.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::{FakeControl, FakeProvider, FakeScript, FakeStep, FakeTurn};
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::hub::PostOrigin;
use ai_chatrooms::instance::{
    self, Claim, FOCUS_FILE, InstanceError, InstanceLock, LOCK_FILE, ask_focus, serve_focus,
};
use ai_chatrooms::model::{
    DeliveryState, MemberId, MemberState, MessageDraft, NewAgent, NewRoom, ProviderId, RoomId,
    TurnState, TurnTrigger,
};
use ai_chatrooms::process::platform::{self, IdentityCheck, Signal};
use ai_chatrooms::state::{Core, CoreConfig, SCRATCH_DIR};
use ai_chatrooms::store::{DATABASE_FILE, Store};

const WAIT: Duration = Duration::from_secs(30);
const RECHECK: Duration = Duration::from_millis(25);
const FAKE: &str = "fake";

fn config(dir: &Path, provider: &Arc<FakeProvider>) -> CoreConfig {
    CoreConfig::new(
        "test",
        "0",
        dir,
        vec![Arc::clone(provider) as Arc<dyn DriverFactory>],
        Arc::new(RecordingSink::new()) as Arc<dyn EventSink>,
        ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(FAKE)]),
    )
}

async fn start(dir: &Path) -> (Core, FakeControl) {
    let (provider, fake) = FakeProvider::new(FAKE);
    let core = Core::start_with(config(dir, &provider)).await.unwrap();
    fake.hold_core_token(core.weak_token());
    (core, fake)
}

/// Polls `check` until it is true, at most [`WAIT`].
async fn eventually(what: &str, mut check: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the test waits for: {what}"
        );
        tokio::time::sleep(RECHECK).await;
    }
}

async fn stop(core: &Core, fake: &FakeControl) {
    tokio::time::timeout(WAIT, core.shutdown()).await.unwrap();
    tokio::time::timeout(WAIT, core.abort()).await.unwrap();
    assert_eq!(fake.violations(), Vec::<String>::new());
}

async fn delivery(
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

/// A second core on the data directory of a running core fails before it
/// opens the store: the recovery does not reset the delivery of the running
/// turn, the turn stays `running`, and the scratch root keeps the directory
/// of the member.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_core_on_the_same_directory_changes_nothing_of_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let (core, fake) = start(dir.path()).await;
    fake.default_script(FakeScript {
        turns: vec![FakeTurn::new(vec![FakeStep::Wait("gate".into())])],
        ..FakeScript::default()
    });
    let snapshot = core
        .hub()
        .create_room(NewRoom {
            name: "room".into(),
            brief: String::new(),
            repo_path: repo.to_string_lossy().into_owned(),
            agents: vec![NewAgent {
                about: String::new(),
                name: "a".into(),
                role: "worker".into(),
                provider: ProviderId::from(FAKE),
                model: None,
                effort: None,
                prompt: String::new(),
                is_moderator: false,
                worktree: false,
                permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            }],
            base_branch: None,
            settings: Default::default(),
            // M5 (`docs/design-m5.md`, section 13.1): each room has a
            // moderator.
            moderator: Some(ai_chatrooms::model::NewModerator {
                name: "moderator".into(),
                settings: ai_chatrooms::model::ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from(FAKE),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
        })
        .await
        .unwrap();
    let room = snapshot.room.id.clone();
    let a = snapshot
        .members
        .iter()
        .find(|member| member.name == "a")
        .unwrap()
        .id
        .clone();
    let store = core.store().clone();
    eventually("a is idle", async || {
        store.member(&a).await.unwrap().unwrap().status.state == MemberState::Idle
    })
    .await;
    let seq = core
        .hub()
        .post(
            PostOrigin::Human { room: room.clone() },
            MessageDraft {
                to: vec!["a".into()],
                body: "work".into(),
                kind: None,
                reply_to: None,
                urgent: false,
            },
        )
        .await
        .unwrap()
        .seq;
    eventually("the delivery is in the turn", async || {
        delivery(&store, &room, seq, &a).await.0 == DeliveryState::InTurn
    })
    .await;
    // Issue #190: the delivery is `in_turn` before the supervisor writes the
    // row of the turn (at `Effect::BeginTurn`). Until then, the last turn of
    // `a` is its completed start turn. Wait for the running delivery turn.
    eventually("the delivery turn runs", async || {
        store
            .supervisor()
            .turns_of(&a)
            .await
            .unwrap()
            .last()
            .is_some_and(|turn| {
                turn.trigger == TurnTrigger::Delivery && turn.state == TurnState::Running
            })
    })
    .await;
    let member_dir = dir.path().join(SCRATCH_DIR).join(a.as_str());
    assert!(member_dir.is_dir());

    // The second copy.
    let (provider, _fake) = FakeProvider::new(FAKE);
    let error = Core::start_with(config(dir.path(), &provider))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("another copy of the app"), "{error}");
    // Nothing of the first copy changed.
    assert_eq!(
        delivery(&store, &room, seq, &a).await,
        (DeliveryState::InTurn, 0)
    );
    let turns = store.supervisor().turns_of(&a).await.unwrap();
    assert_eq!(turns.last().unwrap().state, TurnState::Running);
    assert!(
        member_dir.is_dir(),
        "the scratch root of the first copy stays"
    );
    // The first copy works on.
    fake.release("gate");
    eventually("the delivery is done", async || {
        delivery(&store, &room, seq, &a).await.0 == DeliveryState::Done
    })
    .await;
    drop(store);
    stop(&core, &fake).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_data_directories_run_at_the_same_time() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (a, fake_a) = start(first.path()).await;
    let (b, fake_b) = start(second.path()).await;
    stop(&a, &fake_a).await;
    stop(&b, &fake_b).await;
}

/// `shutdown` and `abort` release the lock, as the end of the process does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_core_starts_after_the_shutdown_and_after_the_abort() {
    let dir = tempfile::tempdir().unwrap();
    let (core, fake) = start(dir.path()).await;
    core.shutdown().await;
    let (again, fake_again) = start(dir.path()).await;
    tokio::time::timeout(WAIT, again.abort()).await.unwrap();
    let (third, fake_third) = start(dir.path()).await;
    stop(&third, &fake_third).await;
    stop(&core, &fake).await;
    assert_eq!(fake_again.violations(), Vec::<String>::new());
}

/// Set in the child process of the kill test: the data directory.
const LOCK_CHILD: &str = "AICHATROOMS_INSTANCE_LOCK_CHILD";

/// Kills and reaps the child of the kill test when the test fails before
/// its own kill (issue #167). The child is a process of this test only.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A copy of the app that dies by `SIGKILL` leaves its lock file, but not its
/// lock: the next start works. The test runs again in a child process of
/// this binary, which takes the lock, and kills only that child.
#[test]
fn the_lock_of_a_killed_copy_does_not_stop_the_next_start() {
    if let Some(dir) = std::env::var_os(LOCK_CHILD) {
        let _lock = InstanceLock::acquire(Path::new(&dir)).unwrap();
        println!("LOCKED");
        loop {
            std::thread::park();
        }
    }
    use std::io::BufRead;
    let dir = tempfile::tempdir().unwrap();
    let mut child = KillOnDrop(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "the_lock_of_a_killed_copy_does_not_stop_the_next_start",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(LOCK_CHILD, dir.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (lines_tx, lines_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            let Ok(line) = line else { return };
            if lines_tx.send(line).is_err() {
                return;
            }
        }
    });
    loop {
        let line = lines_rx
            .recv_timeout(WAIT)
            .expect("the child takes the lock");
        if line.contains("LOCKED") {
            break;
        }
    }
    // The lock holds while the child lives.
    assert!(matches!(
        InstanceLock::acquire(dir.path()),
        Err(InstanceError::AlreadyRunning)
    ));
    let target = platform::facts(child.0.id()).unwrap().identity();
    assert!(platform::signal(&target, Signal::Kill));
    child.0.wait().unwrap();
    assert_ne!(platform::check(&target), IdentityCheck::Same);
    // The file stays; the lock does not.
    assert!(dir.path().join(LOCK_FILE).is_file());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let (core, fake) = start(dir.path()).await;
        stop(&core, &fake).await;
    });
}

/// The focus request of a second start reaches the first copy; the file
/// with the port and the key is private.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_start_asks_the_first_copy_for_the_focus() {
    let dir = tempfile::tempdir().unwrap();
    let _lock = InstanceLock::acquire(dir.path()).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    let task = serve_focus(dir.path(), move || {
        seen.fetch_add(1, Ordering::SeqCst);
    })
    .await
    .unwrap();
    let mode = std::fs::metadata(dir.path().join(FOCUS_FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(ask_focus(dir.path()).await);
    assert!(ask_focus(dir.path()).await);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    task.stop();
}

/// Review round 1 of PR #159, P2-1: the lock file has mode 0600, so another
/// user cannot hold the lock through a read-only descriptor. An older file
/// with a wider mode gets mode 0600.
#[test]
fn the_lock_file_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(LOCK_FILE);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let lock = InstanceLock::acquire(dir.path()).unwrap();
    assert_eq!(mode(&path), 0o600);
    drop(lock);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let _lock = InstanceLock::acquire(dir.path()).unwrap();
    assert_eq!(mode(&path), 0o600);
}

/// Review round 1 of PR #159, P2-3: the lock comes before the store. With
/// the lock held and a file that is not SQLite in place of the database, a
/// second core gets the "another copy" error, not a store error: it never
/// opened (or migrated) the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lock_comes_before_the_store_opens() {
    let dir = tempfile::tempdir().unwrap();
    let _lock = InstanceLock::acquire(dir.path()).unwrap();
    std::fs::write(dir.path().join(DATABASE_FILE), [0xffu8; 4096]).unwrap();
    let (provider, _fake) = FakeProvider::new(FAKE);
    let error = Core::start_with(config(dir.path(), &provider))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("another copy of the app"), "{error}");
}

/// Issue #167: a symbolic link in place of the lock file is refused, also a
/// link to a missing file. The target is not locked, changed or made.
#[test]
fn a_symbolic_link_in_place_of_the_lock_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, b"keep").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::os::unix::fs::symlink(&target, data.join(LOCK_FILE)).unwrap();
    assert!(matches!(
        InstanceLock::acquire(&data),
        Err(InstanceError::Io(_))
    ));
    let mode = std::fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644);
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");

    let missing = dir.path().join("missing");
    std::fs::remove_file(data.join(LOCK_FILE)).unwrap();
    std::os::unix::fs::symlink(&missing, data.join(LOCK_FILE)).unwrap();
    assert!(matches!(
        InstanceLock::acquire(&data),
        Err(InstanceError::Io(_))
    ));
    assert!(!missing.exists());
}

/// Issue #167: the lock makes a missing data directory with mode 0700, and
/// does not change the mode of a directory that exists.
#[test]
fn a_new_data_directory_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let nested = dir.path().join("a").join("b");
    let lock = InstanceLock::acquire(&nested).unwrap();
    assert_eq!(mode(&nested), 0o700);
    assert_eq!(mode(&dir.path().join("a")), 0o700);
    drop(lock);
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _lock = InstanceLock::acquire(&shared).unwrap();
    assert_eq!(mode(&shared), 0o755);
}

/// Issue #167: the core keeps the focus server of `claim`. At the shutdown
/// it stops answering and removes the focus file, and the next claim is
/// the first copy.
/// The value of `count` when it is `want`, or at the time limit `WAIT`.
async fn wait_for_count(count: &AtomicUsize, want: usize) -> usize {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let value = count.load(Ordering::SeqCst);
        if value == want || tokio::time::Instant::now() >= deadline {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shutdown_closes_the_focus_server_of_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    let claim = instance::claim(dir.path(), move || {
        seen.fetch_add(1, Ordering::SeqCst);
    })
    .await
    .unwrap();
    let Claim::First {
        lock,
        focus: Some(focus),
    } = claim
    else {
        panic!("the first claim is not First with a focus server: {claim:?}");
    };
    let (provider, fake) = FakeProvider::new(FAKE);
    let core = Core::start_with(
        config(dir.path(), &provider)
            .with_instance_lock(lock)
            .with_focus_server(focus),
    )
    .await
    .unwrap();
    fake.hold_core_token(core.weak_token());
    assert!(matches!(
        instance::claim(dir.path(), || {}).await.unwrap(),
        Claim::Second { focused: true }
    ));
    // The focus server writes its answer before it calls the callback
    // (`instance.rs`, `wait_for_count`): wait for the count.
    assert_eq!(wait_for_count(&count, 1).await, 1);
    tokio::time::timeout(WAIT, core.shutdown()).await.unwrap();
    assert!(!dir.path().join(FOCUS_FILE).exists());
    assert!(!ask_focus(dir.path()).await);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    match instance::claim(dir.path(), || {}).await.unwrap() {
        Claim::First { focus, .. } => {
            if let Some(focus) = focus {
                focus.close();
            }
        }
        second @ Claim::Second { .. } => panic!("the lock is still held: {second:?}"),
    }
    stop(&core, &fake).await;
}
