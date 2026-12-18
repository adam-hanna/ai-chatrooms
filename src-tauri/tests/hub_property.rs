//! The property test of the hub (PRD 13, "Test requirements"; `docs/design.md`,
//! section 9; issue #73).
//!
//! The test plays the supervisor against the real hub task and the real store,
//! on a temporary database file. It drives the hub only through the public API:
//! `Store`, `spawn_hub` and `HubHandle`. Two hooks are not part of that API:
//!
//! - The `SupervisorLink` and the `EventSink` of the test read the store when
//!   the hub calls them. Thus they prove that the hub committed a change before
//!   it woke a member or emitted an event. The hooks can also hold the hub task
//!   in a wake or in a `MemberChanged` event. Then the test puts commands in
//!   the queue at an exact point, or crashes the hub between a commit and its
//!   answer.
//! - The test adds SQLite triggers to its temporary database. Three of them
//!   make a write fail for a marked body, input ID or turn ID. Thus the test
//!   proves that a failed transaction changes nothing. The M2 test sets a flag
//!   that makes the second write of a command with two writes fail, and then
//!   crashes the hub (`SPLIT_TRIGGERS`).
//!
//! The model in this file is an independent statement of the rules: PRD 7.1
//! (depth), PRD 7.2 (routing), PRD 7.4 and design 4.1 (the delivery lifecycle,
//! the attempts, the events and the wakes), and design 3.3 (`recover` and the
//! size limit of a claim). It does not call the code under test, and it
//! states the limits itself.
//!
//! A second model, at the end of the file, covers the operations of M2
//! (`docs/design-m2.md`, section 12; issue #229): the moderator, the room
//! lifecycle, the guardrails and the routing timeout on a manual clock. Its
//! header gives its checks.
//!
//! The M3 test (`docs/design-m3.md`, section 14; issue #286) uses the M2
//! model and adds the operations of the actor that M3 adds: requests and
//! their answers, Stop turn, the compaction step, the Edit, the handoff, the
//! adoption and Start fresh, with crashes between their steps. The header
//! of "M3 (#286)" gives its checks. The machine properties in
//! `supervisor/machine/mod.rs` cover the same operations in the machine.
//!
//! The M4 test (`docs/design-m4.md`, section 15; issue #331) uses the same
//! model and adds urgent posts, the urgent claims of a steer and each end of
//! a steer, and Delete room. The header of "M4 (#331)" gives its checks.
//!
//! No assertion depends on time, and no test sleeps. Each case is
//! deterministic for its list of operations: the M2 test gives the hub and
//! the store one manual clock. No wait of the test
//! depends on a correct hub: a wait for a hold also ends when the held
//! command answers, and a case that hangs anyway fails after `CASE_LIMIT`
//! with its operations. Set `HUB_PROPERTY_CASES` for a long run, for example
//! `HUB_PROPERTY_CASES=5000 pnpm --dir <worktree> test:rust --test hub_property`:
//! the sequential M1 test runs that count, and the concurrent test, the M2
//! test, the M3 test and the M4 test each run a quarter of it.
//! `PROPTEST_CASES` also works, but proptest applies it after this file, so
//! each test then runs exactly that count.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::{Future, poll_fn};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use ai_chatrooms::clock::{ManualClock, SystemClock, WallClock};
use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{
    Addressee, Claim, Cut, HubError, HubHandle, HubOptions, ItemRouting, PostOrigin,
    SupervisorLink, TurnBatch, spawn_hub_with,
};
use ai_chatrooms::model::{
    ALL_MEMBERS, AdoptSession, ApprovalId, ApprovalState, CatchUp, CatchUpKind, CompactionCause,
    ContextPolicy, ContextRevs, ContextTrigger, DecisionAction, DecisionDraft, Delivery,
    DeliveryState, GATE_PREVIEW_BYTES, HUMAN_MEMBER_NAME, Hold, HoldReason, InputId, MemberId,
    MemberKind, Message, MessageDraft, MessageKind, NewAgent, NewApproval, NewMember, NewRoom,
    PauseReason, PermissionId, PostReceipt, ProviderId, RestartReason, RoomAction, RoomEventKind,
    RoomId, RoomPatch, RoomSettings, RoomState, Route, RoutingState, Seq, SessionId, SessionOrigin,
    SessionRowId, TurnId, TurnTrigger, UnixMillis,
};
use ai_chatrooms::store::{
    DATABASE_FILE, InputOutcome, NewTurn, RecoveryReport, Store, StoreError,
};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// The count of cases of the sequential test when `HUB_PROPERTY_CASES` is not
/// set.
const DEFAULT_CASES: u32 = 256;
/// The count of cases of the concurrent test is this part of the count of the
/// sequential test.
const CONCURRENT_DIVISOR: u32 = 4;
/// The highest count of agents in the room of the sequential test.
const MAX_AGENTS: usize = 4;
const _: () = assert!(
    MAX_AGENTS <= 16,
    "the concurrency limit of the room holds no claim"
);
/// The name of the room of the sequential test.
const ROOM_NAME: &str = "prop";

// The limits of the rules, stated here from the documents and not imported
// from the crate, so that a wrong constant in the crate fails the test.

/// PRD 7.4: a delivery is `failed` when it was "returned to `pending` 3
/// times without a completed turn".
const ATTEMPTS_TO_FAIL: u32 = 3;
/// PRD 7.1 and design 5.3: a body has at most 32 KiB.
const MAX_BODY: usize = 32 * 1024;
/// Design 3.3, "Size limit": one claim takes the pending deliveries in `seq`
/// order while the sum of their body bytes stays at or below 64 KiB, and
/// always the first one.
const CLAIM_LIMIT: usize = 64 * 1024;
/// The sizes of a large body. Two bodies of `MAX_BODY`, or four of half of
/// it, are exactly `CLAIM_LIMIT`, so a claim reaches the limit exactly. Three
/// of the other sizes are more than the limit.
const LARGE_BODIES: [usize; 4] = [MAX_BODY, MAX_BODY / 2, 22 * 1024 + 7, 27_000];

/// The proptest settings. `HUB_PROPERTY_CASES` replaces the default count.
/// proptest applies `PROPTEST_CASES` after this function, so that variable
/// gives each test the same count.
fn config(default_cases: u32) -> ProptestConfig {
    let cases = std::env::var("HUB_PROPERTY_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default_cases);
    let defaults = ProptestConfig::default();
    // A bug that makes each case hang costs `CASE_LIMIT` for each shrink
    // step. This limit makes the run print the smallest case found so far
    // after a few minutes, well within a CI job. `PROPTEST_MAX_SHRINK_TIME`
    // (in milliseconds) replaces it.
    let max_shrink_time = if std::env::var_os("PROPTEST_MAX_SHRINK_TIME").is_some() {
        defaults.max_shrink_time
    } else {
        MAX_SHRINK_TIME_MS
    };
    ProptestConfig {
        cases,
        max_shrink_time,
        // A failure is saved in `tests/hub_property.proptest-regressions`, and
        // each later run tries it first. Commit the file only when it holds a
        // real regression.
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource(
            "proptest-regressions",
        ))),
        ..defaults
    }
}

/// The time limit of the shrink of one failure, in milliseconds. A normal
/// failure shrinks in a few seconds.
const MAX_SHRINK_TIME_MS: u32 = 120_000;

/// The settings of the concurrent test: a part of the cases of the sequential
/// test.
fn concurrent_config() -> ProptestConfig {
    let sequential = config(DEFAULT_CASES);
    ProptestConfig {
        cases: (sequential.cases / CONCURRENT_DIVISOR).max(1),
        ..sequential
    }
}

/// A runtime with 4 worker threads for one case. The hooks of the test call
/// `block_in_place`, which needs the multi-thread runtime.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs a store read in a hook of the hub. The hub task calls the hook, so the
/// read sees exactly what the hub committed before the call.
fn read_now<T>(read: impl Future<Output = T>) -> T {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(read))
}

// ----- The hooks: one link and one sink that check the store -----

/// What the hooks saw, in the order of the calls.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    /// `MessageAppended`.
    Appended {
        room: RoomId,
        seq: Seq,
        failed_for: BTreeSet<MemberId>,
    },
    /// `MemberChanged`, with its pending count.
    Pending { member: MemberId, count: u32 },
    /// A wake, with what the store holds at that moment: the `next_seq` of
    /// the room of the member, the pending count of the member and the count
    /// of decision rows of the room.
    Wake {
        member: MemberId,
        next_seq: Seq,
        pending: u32,
        decisions: usize,
    },
    /// M4 (#331): `SupervisorLink::urgent`. `pending`: at that moment, the
    /// `seq` of each urgent message with a committed `pending` delivery for
    /// the member.
    Urgent { member: MemberId, pending: Vec<Seq> },
    /// M4 (#331): `room://deleted`.
    Deleted { room: RoomId },
}

/// Where the hub task stops for the test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoldAt {
    /// The next wake: after the commit of a send.
    Wake,
    /// The next `MemberChanged` event: after the commit of a claim.
    MemberChanged,
}

/// Holds the hub task at its next `at` until the test releases it.
struct Arm {
    at: HoldAt,
    /// After the release the hub task panics: a crash after a commit and before
    /// the answer.
    crash: bool,
    entered: oneshot::Sender<()>,
    release: std_mpsc::Receiver<()>,
}

/// The payload of the panic of [`Arm::crash`]. `resume_unwind` does not call
/// the panic hook, so the crash prints nothing.
struct SimulatedCrash;

/// The `SupervisorLink` and the `EventSink` of the tests.
#[derive(Default)]
struct Recorder {
    /// The store of the running hub. `None` while the hub is down.
    store: Mutex<Option<Store>>,
    seen: Mutex<Vec<Seen>>,
    /// Each broken rule that a hook found. A hook does not panic in the hub
    /// task: the test reads this list after each operation.
    problems: Mutex<Vec<String>>,
    arm: Mutex<Option<Arm>>,
    /// The room of each agent. A member never changes its room.
    rooms: Mutex<BTreeMap<MemberId, RoomId>>,
    /// The M2 test: a wake with no pending delivery is correct. `Resume`,
    /// new settings and a free turn slot wake members with nothing to claim
    /// (`docs/design-m2.md`, sections 5.5 and 5.6). The M2 test checks the
    /// values of [`Seen::Wake`] instead.
    any_wake: AtomicBool,
    /// Each `stop_member` call: the member and `end_session` (#286). The
    /// test plays the actor that stops.
    stops: Mutex<Vec<(MemberId, bool)>>,
}

impl Recorder {
    fn store(&self) -> Option<Store> {
        lock(&self.store).clone()
    }

    fn problem(&self, text: String) {
        lock(&self.problems).push(text);
    }

    fn take_seen(&self) -> Vec<Seen> {
        std::mem::take(&mut *lock(&self.seen))
    }

    fn take_problems(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.problems))
    }

    /// Holds the hub at its next `at`. Returns the signal that the hub is
    /// held and the sender that releases it.
    fn arm(&self, crash: bool, at: HoldAt) -> (oneshot::Receiver<()>, std_mpsc::Sender<()>) {
        let (entered, entered_rx) = oneshot::channel();
        let (release_tx, release) = std_mpsc::channel();
        let old = lock(&self.arm).replace(Arm {
            at,
            crash,
            entered,
            release,
        });
        assert!(old.is_none(), "one arm at a time");
        (entered_rx, release_tx)
    }

    /// Runs in the hub task. When the test armed a hold at `at`, signals it,
    /// waits for the release, and then crashes the hub when asked.
    fn hold(&self, at: HoldAt) {
        let arm = {
            let mut armed = lock(&self.arm);
            if armed.as_ref().is_some_and(|arm| arm.at == at) {
                armed.take()
            } else {
                None
            }
        };
        if let Some(arm) = arm {
            let _ = arm.entered.send(());
            let released = tokio::task::block_in_place(|| arm.release.recv());
            assert!(released.is_ok(), "the test releases the hub");
            if arm.crash {
                std::panic::resume_unwind(Box::new(SimulatedCrash));
            }
        }
    }
}

impl SupervisorLink for Recorder {
    fn member_added(&self, _member: MemberId) {}

    fn stop_member(&self, member: MemberId, end_session: bool) {
        lock(&self.stops).push((member, end_session));
    }

    fn wake(&self, member: MemberId) {
        // Commit before delivery (PRD 5): a woken member finds a committed
        // pending delivery. The test also gets the `next_seq` of the room, the
        // pending count and the decisions, so that it can prove that the wake
        // came after the last commit of its command.
        let (mut next_seq, mut pending, mut decisions) = (0, 0, 0);
        if let Some(store) = self.store() {
            let room = lock(&self.rooms).get(&member).cloned();
            let read = read_now(async {
                let Some(room) = room else {
                    return Ok::<_, StoreError>(None);
                };
                let counts = store.pending_counts(&room).await?;
                let decisions = store.decisions(&room, 1, Seq::MAX).await?.len();
                let room = store.room(&room).await?;
                Ok(Some((
                    counts
                        .iter()
                        .find(|(id, _)| *id == member)
                        .map_or(0, |(_, count)| *count),
                    room.map_or(0, |room| room.next_seq),
                    decisions,
                )))
            });
            match read {
                Ok(Some((count, seq, decided))) => {
                    (next_seq, pending, decisions) = (seq, count, decided);
                    if count == 0 && !self.any_wake.load(Ordering::Relaxed) {
                        self.problem(format!(
                            "wake({member}) came, but the store has no pending delivery for the member"
                        ));
                    }
                }
                Ok(None) => self.problem(format!(
                    "wake({member}): not an agent of a room of the test"
                )),
                Err(error) => {
                    self.problem(format!("wake({member}): the store read failed: {error}"))
                }
            }
        }
        lock(&self.seen).push(Seen::Wake {
            member: member.clone(),
            next_seq,
            pending,
            decisions,
        });
        self.hold(HoldAt::Wake);
    }

    fn urgent(&self, member: MemberId) {
        // Commit before delivery (PRD 5, design-m4 7.4): the member that the
        // hub tells about an urgent message finds a committed `pending`
        // delivery of an urgent message.
        let mut pending = Vec::new();
        if let Some(store) = self.store() {
            let room = lock(&self.rooms).get(&member).cloned();
            let read = read_now(async {
                let mut seqs = Vec::new();
                let Some(room) = room else {
                    return Ok::<_, StoreError>(seqs);
                };
                for message in store.messages(&room, Some(0), 10_000, None).await? {
                    if !message.urgent {
                        continue;
                    }
                    let deliveries = store.deliveries(&room, message.seq).await?;
                    if deliveries.iter().any(|delivery| {
                        delivery.recipient == member && delivery.state == DeliveryState::Pending
                    }) {
                        seqs.push(message.seq);
                    }
                }
                Ok(seqs)
            });
            match read {
                Ok(found) => pending = found,
                Err(error) => {
                    self.problem(format!("urgent({member}): the store read failed: {error}"));
                }
            }
        }
        lock(&self.seen).push(Seen::Urgent { member, pending });
    }
}

impl EventSink for Recorder {
    fn emit(&self, event: UiEvent) {
        match event {
            UiEvent::MessageAppended(view) => {
                // Commit before the event: the message is in the store, and
                // `failedFor` names exactly the failed deliveries of the store.
                if let Some(store) = self.store() {
                    let read = read_now(async {
                        let messages = store
                            .messages(&view.room_id, Some(view.seq - 1), 1, None)
                            .await?;
                        let deliveries = if view.failed_for.is_empty() {
                            Vec::new()
                        } else {
                            store.deliveries(&view.room_id, view.seq).await?
                        };
                        Ok::<_, StoreError>((messages, deliveries))
                    });
                    match read {
                        Ok((messages, deliveries)) => {
                            let same = messages.first().is_some_and(|message| {
                                message.seq == view.seq
                                    && message.body == view.body
                                    && message.from == view.from
                                    && message.depth == view.depth
                            });
                            if !same {
                                self.problem(format!(
                                    "MessageAppended for seq {} came before the message was committed",
                                    view.seq
                                ));
                            }
                            let failed: BTreeSet<MemberId> = deliveries
                                .into_iter()
                                .filter(|delivery| delivery.state == DeliveryState::Failed)
                                .map(|delivery| delivery.recipient)
                                .collect();
                            let shown: BTreeSet<MemberId> =
                                view.failed_for.iter().cloned().collect();
                            if !view.failed_for.is_empty() && shown != failed {
                                self.problem(format!(
                                    "MessageAppended for seq {} shows failedFor {shown:?}, the store has {failed:?}",
                                    view.seq
                                ));
                            }
                        }
                        Err(error) => self.problem(format!(
                            "MessageAppended for seq {}: the store read failed: {error}",
                            view.seq
                        )),
                    }
                }
                lock(&self.seen).push(Seen::Appended {
                    room: view.room_id.clone(),
                    seq: view.seq,
                    failed_for: view.failed_for.into_iter().collect(),
                });
            }
            UiEvent::MemberChanged(view) => {
                lock(&self.seen).push(Seen::Pending {
                    member: view.id,
                    count: view.pending_deliveries,
                });
                self.hold(HoldAt::MemberChanged);
            }
            UiEvent::RoomDeleted(deleted) => {
                lock(&self.seen).push(Seen::Deleted {
                    room: deleted.room_id,
                });
            }
            _ => {}
        }
    }
}

// ----- The real hub and store on a temporary file -----

/// SQLite triggers that make one write fail. Only the test database has them.
/// A body that starts with `fault-m-` fails at the insert of the message, a
/// body that starts with `fault-d-` at the insert of its first delivery. An
/// input ID or a turn ID that starts with `fault-` fails the update of a
/// delivery.
const FAULT_TRIGGERS: [&str; 3] = [
    "CREATE TRIGGER test_fault_message BEFORE INSERT ON messages \
     WHEN NEW.body LIKE 'fault-m-%' \
     BEGIN SELECT RAISE(ABORT, 'test fault: message'); END",
    "CREATE TRIGGER test_fault_delivery BEFORE INSERT ON deliveries \
     WHEN (SELECT body FROM messages WHERE room_id = NEW.room_id AND seq = NEW.seq) \
       LIKE 'fault-d-%' \
     BEGIN SELECT RAISE(ABORT, 'test fault: delivery'); END",
    "CREATE TRIGGER test_fault_update BEFORE UPDATE ON deliveries \
     WHEN NEW.input_id LIKE 'fault-%' OR NEW.turn_id LIKE 'fault-%' \
     BEGIN SELECT RAISE(ABORT, 'test fault: delivery update'); END",
];

/// The M2 test: triggers that make the second write of a command with two
/// writes fail while a flag of `test_split` is set (issue #262). The test then
/// crashes the hub. The database then holds the first write without the
/// second, as a crash between the two commits does. It is not an exact copy:
/// the hub can make its best-effort writes after the failed write (for
/// example a room event), which a real crash can lose. `close_decided` fails the close of the rows of a decided message
/// after a decision or a reply (`docs/design-m2.md`, section 5.4).
/// `escalate` fails the escalation after the remove of the moderator (section
/// 5.4). `close_proposal` fails the proposal after its message (section 5.8).
const SPLIT_TRIGGERS: [&str; 4] = [
    "CREATE TABLE test_split (name TEXT PRIMARY KEY)",
    "CREATE TRIGGER test_split_close_decided BEFORE UPDATE OF state ON deliveries \
     WHEN OLD.state = 'pending' AND NEW.state = 'done' \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'close_decided') \
     BEGIN SELECT RAISE(ABORT, 'test split: close_decided'); END",
    "CREATE TRIGGER test_split_escalate BEFORE UPDATE OF routing_state ON messages \
     WHEN OLD.routing_state = 'needs_routing' AND NEW.routing_state = 'needs_human' \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'escalate') \
     BEGIN SELECT RAISE(ABORT, 'test split: escalate'); END",
    "CREATE TRIGGER test_split_close_proposal BEFORE UPDATE OF close_proposal_seq ON rooms \
     WHEN NEW.close_proposal_seq IS NOT NULL \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'close_proposal') \
     BEGIN SELECT RAISE(ABORT, 'test split: close_proposal'); END",
];

async fn install_fault_triggers(path: &Path) {
    use sqlx::Connection;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let options = SqliteConnectOptions::new().filename(path);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    for sql in FAULT_TRIGGERS.into_iter().chain(SPLIT_TRIGGERS) {
        sqlx::query(sql).execute(&mut connection).await.unwrap();
    }
    connection.close().await.unwrap();
}

/// A database file with the migrations and the fault triggers. Each case
/// starts from a copy, so that it does not run the migrations again.
static TEMPLATE: OnceLock<Vec<u8>> = OnceLock::new();

async fn template() -> &'static [u8] {
    if let Some(bytes) = TEMPLATE.get() {
        return bytes;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    let store = Store::open(&path).await.unwrap();
    store.close().await;
    install_fault_triggers(&path).await;
    // The last connection checkpoints the WAL and deletes it.
    let wal = dir.path().join(format!("{DATABASE_FILE}-wal"));
    assert!(!wal.exists(), "the template has no WAL file");
    let bytes = std::fs::read(&path).unwrap();
    TEMPLATE.get_or_init(|| bytes)
}

/// Runs `recover`, then starts a hub (design 4.4, startup steps 3 and 6).
/// Before the start it can set the state of a room: M1 has no hub command
/// for it (design 3.3, `set_room_state`).
fn launch(
    store: &Store,
    rec: &Arc<Recorder>,
    room_state: Option<(RoomId, RoomState)>,
    clock: Option<Arc<ManualClock>>,
) -> impl Future<Output = (HubHandle, JoinHandle<()>, RecoveryReport)> {
    let store = store.clone();
    let rec = Arc::clone(rec);
    async move {
        let mut writer = store.take_hub_writer().unwrap();
        let report = writer.recover().await.unwrap();
        if let Some((room, state)) = room_state {
            writer.set_room_state(&room, state, None).await.unwrap();
        }
        *lock(&rec.store) = Some(store.clone());
        let link: Arc<dyn SupervisorLink> = Arc::clone(&rec) as Arc<dyn SupervisorLink>;
        let events: Arc<dyn EventSink> = Arc::clone(&rec) as Arc<dyn EventSink>;
        let clock: Arc<dyn WallClock> = match clock {
            Some(clock) => clock,
            None => Arc::new(SystemClock),
        };
        let (hub, task) = spawn_hub_with(
            writer,
            store,
            link,
            events,
            HubOptions { clock, gate: false },
        );
        (hub, task, report)
    }
}

struct Harness {
    dir: tempfile::TempDir,
    path: PathBuf,
    store: Option<Store>,
    hub: HubHandle,
    task: Option<JoinHandle<()>>,
    rec: Arc<Recorder>,
    /// The wall clock of the hub and of the store: `None` for the system
    /// clock.
    clock: Option<Arc<ManualClock>>,
}

/// Opens the store with the clock of the hub: one time source for the rows
/// and the guardrails (issue #262).
async fn open_store(path: &Path, clock: Option<&Arc<ManualClock>>) -> Store {
    match clock {
        Some(clock) => Store::open_with_clock(path, Arc::clone(clock) as Arc<dyn WallClock>)
            .await
            .unwrap(),
        None => Store::open(path).await.unwrap(),
    }
}

impl Harness {
    async fn open() -> Self {
        Self::open_with(None).await
    }

    async fn open_with(clock: Option<Arc<ManualClock>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        std::fs::write(&path, template().await).unwrap();
        let store = open_store(&path, clock.as_ref()).await;
        let rec = Arc::new(Recorder::default());
        let (hub, task, report) = launch(&store, &rec, None, clock.clone()).await;
        assert_eq!(report, RecoveryReport::default());
        Self {
            dir,
            path,
            store: Some(store),
            hub,
            task: Some(task),
            rec,
            clock,
        }
    }

    fn store(&self) -> &Store {
        self.store.as_ref().unwrap()
    }

    /// Makes a room with these agents. Returns the room, the human and the
    /// agents in the order of `agents`.
    async fn room(&self, name: &str, agents: &[String]) -> (RoomId, MemberId, Vec<MemberId>) {
        // The model of M1 has no limit of concurrent turns and no depth cap
        // (PRD 7.5): the limits are over what a case can reach, so they
        // never hold a claim or cap a message. The M2 test models them.
        let settings = RoomSettings {
            concurrent_turns: 16,
            depth_cap: 100,
            ..RoomSettings::default()
        };
        self.room_with(name, agents, None, settings).await
    }

    /// Makes a room with these agents, the agent `moderator` as its
    /// moderator, and these settings. Returns the room, the human and the
    /// agents in the order of `agents`.
    async fn room_with(
        &self,
        name: &str,
        agents: &[String],
        moderator: Option<usize>,
        settings: RoomSettings,
    ) -> (RoomId, MemberId, Vec<MemberId>) {
        let spec = NewRoom {
            name: name.to_owned(),
            brief: String::new(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            agents: agents
                .iter()
                .enumerate()
                .map(|(index, agent)| NewAgent {
                    name: agent.clone(),
                    role: "worker".to_owned(),
                    provider: ProviderId::from("test-provider"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    is_moderator: moderator == Some(index),
                    worktree: false,
                    permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
            base_branch: None,
            settings,
            moderator: None,
        };
        let snapshot = self.hub.create_room(spec).await.unwrap();
        let room = snapshot.room.id;
        let members = self.store().members(&room).await.unwrap();
        let human = members
            .iter()
            .find(|member| member.kind == MemberKind::Human)
            .unwrap()
            .id
            .clone();
        let ids = agents
            .iter()
            .map(|agent| {
                members
                    .iter()
                    .find(|member| member.name == *agent)
                    .unwrap()
                    .id
                    .clone()
            })
            .collect::<Vec<MemberId>>();
        lock(&self.rec.rooms).extend(ids.iter().map(|id| (id.clone(), room.clone())));
        self.rec.take_seen();
        (room, human, ids)
    }

    /// The hub crashes while it waits for a command: the task is aborted.
    /// Then the store is dropped and opened again (`Self::restart`).
    async fn crash(&mut self, room_state: Option<(RoomId, RoomState)>) -> RecoveryReport {
        self.abort().await;
        self.restart(room_state).await
    }

    /// The first half of a crash: the hub task is aborted. The store stays
    /// open until `Self::restart`.
    async fn abort(&mut self) {
        let task = self.task.take().unwrap();
        task.abort();
        let joined = task.await;
        assert!(
            joined.as_ref().is_err_and(|error| error.is_cancelled()),
            "the abort stopped the hub: {joined:?}"
        );
    }

    /// The hub task is gone. Drop the store, open the same file again, run
    /// `recover` and start a new hub.
    async fn restart(&mut self, room_state: Option<(RoomId, RoomState)>) -> RecoveryReport {
        *lock(&self.rec.store) = None;
        drop(self.store.take());
        let store = open_store(&self.path, self.clock.as_ref()).await;
        let (hub, task, report) = launch(&store, &self.rec, room_state, self.clock.clone()).await;
        self.store = Some(store);
        self.hub = hub;
        self.task = Some(task);
        report
    }

    async fn close(mut self) {
        self.hub.shutdown().await;
        if let Some(task) = self.task.take() {
            task.await.unwrap();
        }
        *lock(&self.rec.store) = None;
        if let Some(store) = self.store.take() {
            store.close().await;
        }
    }
}

type Queued = Pin<Box<dyn Future<Output = Result<(), HubError>> + Send>>;

/// Polls a command future one time. Its command is then in the queue of the
/// hub: the channel has free places, and `unconstrained` turns off the
/// cooperative budget of tokio. Returns `true` when the future waits for its
/// answer.
async fn enqueue(future: &mut Queued) -> bool {
    poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx).is_pending())).await
}

fn queued<T: Send + 'static>(
    future: impl Future<Output = Result<T, HubError>> + Send + 'static,
) -> Queued {
    Box::pin(tokio::task::unconstrained(
        async move { future.await.map(drop) },
    ))
}

// ----- Operations -----

/// The recipients of a human send.
#[derive(Debug, Clone)]
enum Targets {
    All,
    /// Agent indexes, each one with or without a leading `@`. A name can
    /// occur two times.
    Named(Vec<(usize, bool)>),
}

/// A name in the `to` of an agent send.
#[derive(Debug, Clone)]
enum Name {
    Agent { index: usize, at: bool },
    Human,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Default,
    Task,
    Result,
    Question,
    Fyi,
}

impl Kind {
    fn draft_kind(self) -> Option<MessageKind> {
        match self {
            Self::Default => None,
            Self::Task => Some(MessageKind::Task),
            Self::Result => Some(MessageKind::Result),
            Self::Question => Some(MessageKind::Question),
            Self::Fyi => Some(MessageKind::Fyi),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Done,
    CountedRetry,
    UncountedRetry,
}

impl Outcome {
    fn input_outcome(self) -> InputOutcome {
        match self {
            Self::Done => InputOutcome::Done,
            Self::CountedRetry => InputOutcome::Retry {
                count_attempt: true,
            },
            Self::UncountedRetry => InputOutcome::Retry {
                count_attempt: false,
            },
        }
    }
}

/// A command that is in the queue when the hub crashes. It never runs.
#[derive(Debug, Clone)]
enum QueuedCommand {
    Send(usize),
    Claim(usize),
    Finish(usize),
}

/// A send or a command that the hub must refuse with no change.
#[derive(Debug, Clone)]
enum Invalid {
    UnknownName {
        human: bool,
    },
    EmptyBody {
        human: bool,
    },
    AgentToAll(usize),
    UnknownReplyTo {
        human: bool,
        ahead: u8,
    },
    UnknownSender,
    HumanEmptyTo,
    ClaimUnknownMember,
    FinishUnknownMember,
    /// A body of `MAX_BODY + 1` bytes.
    BodyTooLarge {
        human: bool,
    },
    /// A body with a control character that a body cannot have.
    ControlCharacter {
        human: bool,
    },
    /// The kind `system`: only the app sends it (PRD 9).
    System {
        human: bool,
    },
}

/// A write that a trigger makes fail.
#[derive(Debug, Clone)]
enum Fault {
    /// A human send that fails at the insert of the message.
    Message(Vec<usize>),
    /// A human send that fails at the insert of its first delivery.
    Delivery(Vec<usize>),
    /// A claim that fails at the update of the deliveries.
    Claim(usize),
    /// A finish with `Done` of the oldest open input that fails.
    Finish(usize),
}

/// One operation. An agent index is taken modulo the count of agents.
#[derive(Debug, Clone)]
enum Op {
    /// `large`: a body of one of `LARGE_BODIES`, so that claims reach
    /// `CLAIM_LIMIT`.
    HumanSend {
        to: Targets,
        fyi: bool,
        reply_to: Option<u8>,
        large: Option<u8>,
    },
    /// In a turn when the agent has an open input. Else a send with no input.
    AgentSend {
        from: usize,
        to: Vec<Name>,
        kind: Kind,
        reply_to: Option<u8>,
        large: Option<u8>,
    },
    Claim {
        agent: usize,
    },
    /// One finish for several inputs of the agent (a steered turn, a
    /// shutdown, the manager after a panic): `picks` selects open inputs, in
    /// any order. `stale` adds an input that carries nothing (a finished one
    /// or an unknown one). With no open input, the finish names only such an
    /// input.
    Finish {
        agent: usize,
        outcome: Outcome,
        picks: Vec<u8>,
        stale: bool,
    },
    /// The hub crashes while it waits. The open inputs are forgotten. With
    /// `pause` the room is `paused` after the restart, else `running`.
    Crash {
        pause: bool,
    },
    /// A human send to these agents. The hub crashes in the first wake of the
    /// send, after the commit and before the answer, with these commands in
    /// its queue.
    CrashInWake {
        to: Vec<usize>,
        queued: Vec<QueuedCommand>,
    },
    /// A claim of the agent. The hub crashes at its `MemberChanged` event,
    /// after the commit and before the answer, with these commands in its
    /// queue. With nothing to claim, the claim answers `None` and the hub
    /// crashes while it waits.
    CrashInClaim {
        agent: usize,
        queued: Vec<QueuedCommand>,
    },
    /// The caller of a claim drops it before the hub handles it. The hub is
    /// held in a wake of a human send to `to` while the claim goes into the
    /// queue.
    AbandonedClaim {
        agent: usize,
        to: Vec<usize>,
    },
    Invalid(Invalid),
    Fault(Fault),
}

#[derive(Debug, Clone)]
struct Case {
    agents: usize,
    ops: Vec<Op>,
}

fn agent() -> impl Strategy<Value = usize> {
    0..MAX_AGENTS
}

fn agents() -> impl Strategy<Value = Vec<usize>> {
    vec(agent(), 1..=3)
}

fn reply_to() -> impl Strategy<Value = Option<u8>> {
    proptest::option::weighted(0.2, any::<u8>())
}

/// Sometimes a large body: an index into `LARGE_BODIES`.
fn large() -> impl Strategy<Value = Option<u8>> {
    proptest::option::weighted(0.12, any::<u8>())
}

fn op() -> impl Strategy<Value = Op> {
    let targets = prop_oneof![
        1 => Just(Targets::All),
        4 => vec((agent(), any::<bool>()), 1..=4).prop_map(Targets::Named),
    ];
    let name = prop_oneof![
        4 => (agent(), any::<bool>()).prop_map(|(index, at)| Name::Agent { index, at }),
        1 => Just(Name::Human),
    ];
    let kind = prop_oneof![
        4 => Just(Kind::Default),
        1 => Just(Kind::Task),
        1 => Just(Kind::Result),
        1 => Just(Kind::Question),
        1 => Just(Kind::Fyi),
    ];
    let outcome = prop_oneof![
        3 => Just(Outcome::Done),
        2 => Just(Outcome::CountedRetry),
        1 => Just(Outcome::UncountedRetry),
    ];
    let pending = prop_oneof![
        agent().prop_map(QueuedCommand::Send),
        agent().prop_map(QueuedCommand::Claim),
        agent().prop_map(QueuedCommand::Finish),
    ];
    let invalid = prop_oneof![
        any::<bool>().prop_map(|human| Invalid::UnknownName { human }),
        any::<bool>().prop_map(|human| Invalid::EmptyBody { human }),
        agent().prop_map(Invalid::AgentToAll),
        (any::<bool>(), 0..3u8).prop_map(|(human, ahead)| Invalid::UnknownReplyTo { human, ahead }),
        Just(Invalid::UnknownSender),
        Just(Invalid::HumanEmptyTo),
        Just(Invalid::ClaimUnknownMember),
        Just(Invalid::FinishUnknownMember),
        any::<bool>().prop_map(|human| Invalid::BodyTooLarge { human }),
        any::<bool>().prop_map(|human| Invalid::ControlCharacter { human }),
        any::<bool>().prop_map(|human| Invalid::System { human }),
    ];
    let fault = prop_oneof![
        agents().prop_map(Fault::Message),
        agents().prop_map(Fault::Delivery),
        agent().prop_map(Fault::Claim),
        agent().prop_map(Fault::Finish),
    ];
    let picks = prop_oneof![
        3 => vec(any::<u8>(), 1..=1),
        2 => vec(any::<u8>(), 2..=3),
    ];
    prop_oneof![
        4 => (targets, any::<bool>(), reply_to(), large())
            .prop_map(|(to, fyi, reply_to, large)| Op::HumanSend { to, fyi, reply_to, large }),
        4 => (agent(), vec(name, 0..=3), kind, reply_to(), large()).prop_map(
            |(from, to, kind, reply_to, large)| Op::AgentSend { from, to, kind, reply_to, large }
        ),
        5 => agent().prop_map(|agent| Op::Claim { agent }),
        5 => (agent(), outcome, picks, proptest::bool::weighted(0.15)).prop_map(
            |(agent, outcome, picks, stale)| Op::Finish { agent, outcome, picks, stale }
        ),
        1 => prop_oneof![3 => Just(false), 1 => Just(true)].prop_map(|pause| Op::Crash { pause }),
        1 => (agents(), vec(pending.clone(), 0..=4)).prop_map(|(to, queued)| Op::CrashInWake { to, queued }),
        1 => (agent(), vec(pending, 0..=2)).prop_map(|(agent, queued)| Op::CrashInClaim { agent, queued }),
        1 => (agent(), agents()).prop_map(|(agent, to)| Op::AbandonedClaim { agent, to }),
        1 => invalid.prop_map(Op::Invalid),
        1 => fault.prop_map(Op::Fault),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    (2..=MAX_AGENTS, vec(op(), 1..=60)).prop_map(|(agents, ops)| Case { agents, ops })
}

// ----- The model: the rules, stated without the code under test -----

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    Human,
    Agent(usize),
}

/// A message as the rules give it.
#[derive(Debug, Clone)]
struct ModelMessage {
    from: Who,
    /// The `to` of the row, in order (design 4.1): the names of the draft in
    /// the order of their first occurrence, with no sender, and `all`
    /// expanded to the agents in roster order.
    to: Vec<Who>,
    kind: MessageKind,
    body: String,
    reply_to: Option<Seq>,
    depth: u32,
    routing: RoutingState,
    /// The agents that get a delivery.
    recipients: BTreeSet<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelState {
    Pending,
    /// With the input ID.
    InTurn(String),
    /// With the turn ID.
    Done(String),
    Failed,
    /// Only for a row of the store that no rule makes, for example a
    /// `pending` delivery that still has an input ID.
    Unexpected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelDelivery {
    state: ModelState,
    attempts: u32,
}

/// One open input of an agent: its ID and the `seq` values that its claim
/// answered.
#[derive(Debug, Clone)]
struct OpenInput {
    id: String,
    seqs: BTreeSet<Seq>,
}

#[derive(Debug)]
struct Model {
    agents: usize,
    /// Index `seq - 1`. Each message that the hub committed.
    messages: Vec<ModelMessage>,
    deliveries: BTreeMap<(Seq, usize), ModelDelivery>,
    /// The open inputs of each agent, the oldest first.
    open: Vec<VecDeque<OpenInput>>,
    /// The last input that each agent finished.
    closed: Vec<Option<String>>,
    /// For each agent: the highest depth of the input messages of its last
    /// delivery turn (PRD 7.1, issue #195). The hub keeps it in memory, so a
    /// restart clears it.
    last_turn_depth: Vec<Option<u32>>,
    inputs: u64,
    /// While a room is paused, deliveries are created but held (PRD 7.2):
    /// a claim takes nothing.
    paused: bool,
}

impl Model {
    fn new(agents: usize) -> Self {
        Self {
            agents,
            messages: Vec::new(),
            deliveries: BTreeMap::new(),
            open: vec![VecDeque::new(); agents],
            closed: vec![None; agents],
            last_turn_depth: vec![None; agents],
            inputs: 0,
            paused: false,
        }
    }

    fn next_seq(&self) -> Seq {
        Seq::try_from(self.messages.len()).unwrap() + 1
    }

    fn message(&self, seq: Seq) -> &ModelMessage {
        &self.messages[usize::try_from(seq - 1).unwrap()]
    }

    fn new_input(&mut self) -> String {
        self.inputs += 1;
        format!("in-{}", self.inputs)
    }

    /// The `seq` values of the deliveries of the agent in this state.
    fn seqs_where(&self, agent: usize, test: impl Fn(&ModelState) -> bool) -> Vec<Seq> {
        self.deliveries
            .iter()
            .filter(|((_, recipient), delivery)| *recipient == agent && test(&delivery.state))
            .map(|((seq, _), _)| *seq)
            .collect()
    }

    fn pending(&self, agent: usize) -> Vec<Seq> {
        self.seqs_where(agent, |state| *state == ModelState::Pending)
    }

    /// What a claim of the agent takes now: nothing while the room is
    /// paused (PRD 7.2). Else the pending deliveries in `seq` order while the
    /// sum of their body bytes stays at or below `CLAIM_LIMIT`, and always
    /// the first one (design 3.3, "Size limit").
    fn claimable(&self, agent: usize) -> Vec<Seq> {
        if self.paused {
            return Vec::new();
        }
        let mut total = 0;
        let mut seqs = Vec::new();
        for seq in self.pending(agent) {
            total += self.message(seq).body.len();
            if !seqs.is_empty() && total > CLAIM_LIMIT {
                break;
            }
            seqs.push(seq);
        }
        seqs
    }

    fn pending_count(&self, agent: usize) -> u32 {
        u32::try_from(self.pending(agent).len()).unwrap()
    }

    /// The open deliveries of the agent: (`seq`, input ID), in `seq` order.
    fn in_turn(&self, agent: usize) -> Vec<(Seq, String)> {
        self.deliveries
            .iter()
            .filter(|((_, recipient), _)| *recipient == agent)
            .filter_map(|((seq, _), delivery)| match &delivery.state {
                ModelState::InTurn(input) => Some((*seq, input.clone())),
                _ => None,
            })
            .collect()
    }

    fn failed_for(&self, seq: Seq) -> BTreeSet<usize> {
        self.deliveries
            .iter()
            .filter(|((message, _), delivery)| {
                *message == seq && delivery.state == ModelState::Failed
            })
            .map(|((_, recipient), _)| *recipient)
            .collect()
    }

    /// The message that a valid send makes (PRD 7.1, 7.2; design 4.1).
    fn expect_send(
        &self,
        from: Who,
        to: &[Who],
        kind: MessageKind,
        reply_to: Option<Seq>,
        body: String,
    ) -> ModelMessage {
        // The sender's own name is ignored. A name two times is one entry, at
        // its first place.
        let mut ordered: Vec<Who> = Vec::new();
        for who in to {
            if *who != from && !ordered.contains(who) {
                ordered.push(*who);
            }
        }
        let to = ordered;
        // The human reads the log and gets no delivery (design 4.1). An `fyi`
        // is stored only (rule 2). Else each named agent gets one (rule 3).
        let recipients: BTreeSet<usize> = if kind == MessageKind::Fyi {
            BTreeSet::new()
        } else {
            to.iter()
                .filter_map(|who| match who {
                    Who::Agent(agent) => Some(*agent),
                    Who::Human => None,
                })
                .collect()
        };
        let routing = if kind == MessageKind::Fyi {
            RoutingState::StoredOnly
        } else if to.is_empty() {
            // Rule 5: the room of the test has no moderator, so the
            // message waits for the human (`docs/design-m2.md`, section 5.3).
            RoutingState::NeedsHuman
        } else {
            RoutingState::Addressed
        };
        // PRD 7.1: 0 for the human. For an agent: 1 plus the highest depth of
        // the messages of its open inputs. With no open input: 1 plus the
        // depth of its last delivery turn, or 1 with none (issue #195).
        let depth = match from {
            Who::Human => 0,
            Who::Agent(agent) => {
                1 + self
                    .in_turn(agent)
                    .iter()
                    .map(|(seq, _)| self.message(*seq).depth)
                    .max()
                    .or(self.last_turn_depth[agent])
                    .unwrap_or(0)
            }
        };
        ModelMessage {
            from,
            to,
            kind,
            body,
            reply_to,
            depth,
            routing,
            recipients,
        }
    }

    /// The commit of a message: the next `seq`, and one `pending` delivery for
    /// each recipient.
    fn commit(&mut self, message: ModelMessage) -> Seq {
        let seq = self.next_seq();
        for recipient in &message.recipients {
            self.deliveries.insert(
                (seq, *recipient),
                ModelDelivery {
                    state: ModelState::Pending,
                    attempts: 0,
                },
            );
        }
        self.messages.push(message);
        seq
    }

    /// A claim takes the pending deliveries of the agent (PRD 7.4) up to the
    /// size limit.
    fn claim(&mut self, agent: usize, input: &str) -> Vec<Seq> {
        let seqs = self.claimable(agent);
        for seq in &seqs {
            self.deliveries.get_mut(&(*seq, agent)).unwrap().state =
                ModelState::InTurn(input.to_owned());
        }
        seqs
    }

    /// The end of a turn for one or more inputs (PRD 7.4; design 4.1 and 10,
    /// items 4 and 7). Returns the `seq` values whose delivery became
    /// `failed`.
    fn finish(
        &mut self,
        agent: usize,
        inputs: &[String],
        outcome: Outcome,
        turn: &str,
    ) -> Vec<Seq> {
        let mut failed = Vec::new();
        if matches!(outcome, Outcome::Done | Outcome::CountedRetry) {
            let depth = self
                .deliveries
                .iter()
                .filter(|((_, recipient), delivery)| {
                    *recipient == agent
                        && matches!(&delivery.state, ModelState::InTurn(input) if inputs.contains(input))
                })
                .map(|((seq, _), _)| self.message(*seq).depth)
                .max();
            if depth.is_some() {
                self.last_turn_depth[agent] = depth;
            }
        }
        for ((seq, recipient), delivery) in &mut self.deliveries {
            let named = match &delivery.state {
                ModelState::InTurn(input) => inputs.contains(input),
                _ => false,
            };
            if *recipient != agent || !named {
                continue;
            }
            match outcome {
                Outcome::Done => delivery.state = ModelState::Done(turn.to_owned()),
                Outcome::UncountedRetry => delivery.state = ModelState::Pending,
                Outcome::CountedRetry => {
                    delivery.attempts += 1;
                    if delivery.attempts >= ATTEMPTS_TO_FAIL {
                        delivery.state = ModelState::Failed;
                        failed.push(*seq);
                    } else {
                        delivery.state = ModelState::Pending;
                    }
                }
            }
        }
        self.open[agent].retain(|open| !inputs.contains(&open.id));
        self.closed[agent] = inputs.last().cloned();
        failed
    }

    /// A restart after a crash (PRD 7.4; design 3.3): each `in_turn`
    /// delivery counts one attempt and goes back to `pending`, or to `failed`
    /// at the last attempt. The open inputs are gone.
    fn recover(&mut self) -> RecoveryReport {
        let mut report = RecoveryReport::default();
        for delivery in self.deliveries.values_mut() {
            if let ModelState::InTurn(_) = delivery.state {
                delivery.attempts += 1;
                if delivery.attempts >= ATTEMPTS_TO_FAIL {
                    delivery.state = ModelState::Failed;
                    report.failed += 1;
                } else {
                    delivery.state = ModelState::Pending;
                    report.reset_to_pending += 1;
                }
            }
        }
        for open in &mut self.open {
            open.clear();
        }
        self.last_turn_depth.fill(None);
        report
    }
}

// ----- The runner: one case -----

/// A command that the test holds in the hub and then crashes.
enum Held {
    Send { names: Vec<String>, to: Vec<Who> },
    Claim(usize),
}

/// What the held command committed, for the model.
enum Committed {
    Send(Box<ModelMessage>),
    Claim(usize, String),
}

/// The effects that the hooks saw for one operation.
#[derive(Debug, Default)]
struct Effects {
    appended: Vec<(Seq, BTreeSet<MemberId>)>,
    /// The last `MemberChanged` of each member.
    last_pending: BTreeMap<MemberId, u32>,
    /// Sorted.
    wakes: Vec<MemberId>,
    /// The `next_seq` of the room at each wake.
    wake_next_seqs: Vec<Seq>,
}

struct Runner {
    h: Harness,
    room: RoomId,
    human: MemberId,
    agents: Vec<MemberId>,
    names: Vec<String>,
    model: Model,
    bodies: u64,
    /// The current operation, for the assertion messages.
    step: String,
}

impl Runner {
    async fn start(agents: usize) -> Self {
        let h = Harness::open().await;
        let names: Vec<String> = (0..agents).map(|index| format!("a{index}")).collect();
        let (room, human, ids) = h.room(ROOM_NAME, &names).await;
        Self {
            h,
            room,
            human,
            agents: ids,
            names,
            model: Model::new(agents),
            bodies: 0,
            step: "start".to_owned(),
        }
    }

    fn n(&self) -> usize {
        self.model.agents
    }

    fn id(&self, who: Who) -> MemberId {
        match who {
            Who::Human => self.human.clone(),
            Who::Agent(agent) => self.agents[agent].clone(),
        }
    }

    fn name(&self, who: Who) -> String {
        match who {
            Who::Human => HUMAN_MEMBER_NAME.to_owned(),
            Who::Agent(agent) => self.names[agent].clone(),
        }
    }

    fn origin(&self, who: Who) -> PostOrigin {
        match who {
            Who::Human => PostOrigin::Human {
                room: self.room.clone(),
            },
            Who::Agent(agent) => PostOrigin::Member(self.agents[agent].clone()),
        }
    }

    /// A unique body: the prefix and a number.
    fn body(&mut self, prefix: &str) -> String {
        self.body_of(prefix, None)
    }

    /// A unique body. With `large`, it has one of the sizes of `LARGE_BODIES`.
    fn body_of(&mut self, prefix: &str, large: Option<u8>) -> String {
        self.bodies += 1;
        let mut body = format!("{prefix}{}", self.bodies);
        if let Some(pick) = large {
            let size = LARGE_BODIES[usize::from(pick) % LARGE_BODIES.len()];
            body.push('-');
            body.extend(std::iter::repeat_n('x', size - body.len()));
        }
        body
    }

    /// A `reply_to` of an existing message, from a generated number.
    fn reply_to(&self, pick: Option<u8>) -> Option<Seq> {
        let count = Seq::try_from(self.model.messages.len()).unwrap();
        pick.filter(|_| count > 0)
            .map(|pick| Seq::from(pick) % count + 1)
    }

    /// The `to` of a human send: the names, and the agents that they name.
    fn targets(&self, targets: &Targets) -> (Vec<String>, Vec<Who>) {
        match targets {
            Targets::All => (
                vec![ALL_MEMBERS.to_owned()],
                (0..self.n()).map(Who::Agent).collect(),
            ),
            Targets::Named(names) => names
                .iter()
                .map(|(index, at)| {
                    let who = Who::Agent(index % self.n());
                    let prefix = if *at { "@" } else { "" };
                    (format!("{prefix}{}", self.name(who)), who)
                })
                .unzip(),
        }
    }

    fn agent_names(&self, agents: &[usize]) -> (Vec<String>, Vec<Who>) {
        agents
            .iter()
            .map(|index| {
                let who = Who::Agent(index % self.n());
                (self.name(who), who)
            })
            .unzip()
    }

    fn take_effects(&self) -> Effects {
        let mut effects = Effects::default();
        for seen in self.h.rec.take_seen() {
            match seen {
                Seen::Appended {
                    room,
                    seq,
                    failed_for,
                } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                    effects.appended.push((seq, failed_for));
                }
                Seen::Pending { member, count } => {
                    effects.last_pending.insert(member, count);
                }
                Seen::Wake {
                    member, next_seq, ..
                } => {
                    effects.wakes.push(member);
                    effects.wake_next_seqs.push(next_seq);
                }
                Seen::Urgent { .. } | Seen::Deleted { .. } => {
                    panic!("{}: an M4 hook in the M1 test: {seen:?}", self.step);
                }
            }
        }
        effects.wakes.sort();
        effects
    }

    fn check_no_problems(&self) {
        let problems = self.h.rec.take_problems();
        assert!(
            problems.is_empty(),
            "{}: the hooks found broken rules: {problems:#?}",
            self.step
        );
    }

    /// Each `MemberChanged` shows the pending count after the operation.
    fn check_pending_events(&self, effects: &Effects) {
        for (member, count) in &effects.last_pending {
            let agent = self
                .agents
                .iter()
                .position(|id| id == member)
                .unwrap_or_else(|| {
                    panic!("{}: MemberChanged for {member}, not an agent", self.step)
                });
            assert_eq!(
                *count,
                self.model.pending_count(agent),
                "{}: the last MemberChanged of {} shows a wrong pending count",
                self.step,
                self.names[agent]
            );
        }
    }

    /// An operation that the hub refused: no event and no wake.
    fn check_no_effects(&self) {
        self.check_no_problems();
        let effects = self.take_effects();
        assert!(
            effects.appended.is_empty()
                && effects.last_pending.is_empty()
                && effects.wakes.is_empty(),
            "{}: a refused command had effects: {effects:?}",
            self.step
        );
    }

    /// The cheap checks after each operation: `next_seq`, the pending counts,
    /// the open deliveries of `agents`, and each delivery of `seqs`.
    async fn check_rows(&self, agents: &[usize], seqs: &[Seq]) {
        let store = self.h.store();
        let room = store.room(&self.room).await.unwrap().unwrap();
        assert_eq!(
            room.next_seq,
            self.model.next_seq(),
            "{}: next_seq is not 1 plus the count of committed sends",
            self.step
        );
        let state = if self.model.paused {
            RoomState::Paused
        } else {
            RoomState::Running
        };
        assert_eq!(room.state, state, "{}: the state of the room", self.step);

        let counts: BTreeMap<MemberId, u32> = store
            .pending_counts(&self.room)
            .await
            .unwrap()
            .into_iter()
            .collect();
        let expected: BTreeMap<MemberId, u32> = (0..self.n())
            .filter(|agent| self.model.pending_count(*agent) > 0)
            .map(|agent| (self.agents[agent].clone(), self.model.pending_count(agent)))
            .collect();
        assert_eq!(counts, expected, "{}: the pending counts", self.step);

        for agent in agents {
            let in_turn: Vec<(Seq, String)> = store
                .in_turn_deliveries(&self.agents[*agent])
                .await
                .unwrap()
                .into_iter()
                .map(|(delivery, _)| {
                    let input = delivery.input_id.map(|input| input.0).unwrap_or_default();
                    (delivery.seq, input)
                })
                .collect();
            assert_eq!(
                in_turn,
                self.model.in_turn(*agent),
                "{}: the in_turn deliveries of {}",
                self.step,
                self.names[*agent]
            );
        }
        for seq in seqs {
            self.check_deliveries(*seq).await;
        }
    }

    /// The deliveries of one message are the deliveries of the model.
    async fn check_deliveries(&self, seq: Seq) -> Vec<Delivery> {
        let rows = self.h.store().deliveries(&self.room, seq).await.unwrap();
        let mut actual = BTreeMap::new();
        for row in rows.iter().cloned() {
            let agent = self
                .agents
                .iter()
                .position(|id| *id == row.recipient)
                .unwrap_or_else(|| {
                    panic!(
                        "{}: message {seq} has a delivery for {}, which is not an agent (check 4)",
                        self.step, row.recipient
                    )
                });
            // A retry and `recover` clear the input ID (design 3.3).
            let state = match (row.state, row.input_id) {
                (DeliveryState::Pending, None) => ModelState::Pending,
                (DeliveryState::Failed, None) => ModelState::Failed,
                (DeliveryState::InTurn, input) => {
                    ModelState::InTurn(input.map(|input| input.0).unwrap_or_default())
                }
                (DeliveryState::Done, _) => {
                    ModelState::Done(row.turn_id.map(|turn| turn.0).unwrap_or_default())
                }
                (state, Some(input)) => {
                    ModelState::Unexpected(format!("{state:?} with the input ID {input}"))
                }
            };
            let old = actual.insert(
                agent,
                ModelDelivery {
                    state,
                    attempts: row.attempts,
                },
            );
            assert!(
                old.is_none(),
                "{}: message {seq} has two deliveries for one agent",
                self.step
            );
        }
        let expected: BTreeMap<usize, ModelDelivery> = self
            .model
            .deliveries
            .range((seq, 0)..(seq + 1, 0))
            .map(|((_, agent), delivery)| (*agent, delivery.clone()))
            .collect();
        assert_eq!(
            actual, expected,
            "{}: the deliveries of message {seq} (agent index: state)",
            self.step
        );
        rows
    }

    /// The row of one message is the message of the model.
    async fn check_message(&self, seq: Seq) {
        let rows = self
            .h
            .store()
            .messages(&self.room, Some(seq - 1), 1, None)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{}: message {seq} is in the log", self.step);
        assert_eq!(rows[0].seq, seq, "{}: the seq of the row", self.step);
        self.check_message_row(&rows[0]);
    }

    /// One row of the log is the message of the model.
    fn check_message_row(&self, row: &Message) {
        let seq = row.seq;
        let model = self.model.message(seq);
        assert_eq!(
            row.from,
            self.id(model.from),
            "{}: from of message {seq}",
            self.step
        );
        let expected_to: Vec<MemberId> = model.to.iter().map(|who| self.id(*who)).collect();
        assert_eq!(
            row.to, expected_to,
            "{}: to of message {seq}, in order",
            self.step
        );
        assert_eq!(row.kind, model.kind, "{}: kind of message {seq}", self.step);
        assert_eq!(
            row.body, model.body,
            "{}: body of message {seq} (check 5)",
            self.step
        );
        assert_eq!(
            row.reply_to, model.reply_to,
            "{}: reply_to of message {seq}",
            self.step
        );
        assert_eq!(
            row.depth, model.depth,
            "{}: depth of message {seq} (check 7)",
            self.step
        );
        assert_eq!(
            row.routing_state, model.routing,
            "{}: routing state of message {seq}",
            self.step
        );
    }

    /// Check 5 for the whole log: each committed message is in the log, once,
    /// at its `seq`, with its body. Check 1: the `seq` values are 1 to n.
    async fn check_log(&self) -> Vec<Message> {
        let rows = self
            .h
            .store()
            .messages(&self.room, Some(0), u32::MAX, None)
            .await
            .unwrap();
        let seqs: Vec<Seq> = rows.iter().map(|row| row.seq).collect();
        let expected: Vec<Seq> = (1..self.model.next_seq()).collect();
        assert_eq!(
            seqs, expected,
            "{}: the seq values of the log are 1 to n with no gap and no duplicate, and n is the count of committed sends (check 1)",
            self.step
        );
        for row in &rows {
            assert_eq!(
                row.body,
                self.model.message(row.seq).body,
                "{}: message {} keeps its body (check 5)",
                self.step,
                row.seq
            );
        }
        rows
    }

    // ----- Operations -----

    async fn run(&mut self, index: usize, op: &Op) {
        self.step = format!("op {index} ({op:?})");
        match op {
            Op::HumanSend {
                to,
                fyi,
                reply_to,
                large,
            } => {
                let (names, to) = self.targets(to);
                let kind = if *fyi { Kind::Fyi } else { Kind::Default };
                let reply_to = self.reply_to(*reply_to);
                self.send(Who::Human, names, &to, kind, reply_to, *large)
                    .await;
            }
            Op::AgentSend {
                from,
                to,
                kind,
                reply_to,
                large,
            } => {
                let from = Who::Agent(from % self.n());
                let (names, to): (Vec<String>, Vec<Who>) = to
                    .iter()
                    .map(|name| match name {
                        Name::Agent { index, at } => {
                            let who = Who::Agent(index % self.n());
                            let prefix = if *at { "@" } else { "" };
                            (format!("{prefix}{}", self.name(who)), who)
                        }
                        Name::Human => (HUMAN_MEMBER_NAME.to_owned(), Who::Human),
                    })
                    .unzip();
                let reply_to = self.reply_to(*reply_to);
                self.send(from, names, &to, *kind, reply_to, *large).await;
            }
            Op::Claim { agent } => {
                let agent = agent % self.n();
                self.claim(agent).await;
            }
            Op::Finish {
                agent,
                outcome,
                picks,
                stale,
            } => {
                let agent = agent % self.n();
                let inputs = self.inputs_to_finish(agent, picks, *stale);
                self.finish(agent, inputs, *outcome).await;
            }
            Op::Crash { pause } => self.crash(*pause).await,
            Op::CrashInWake { to, queued } => {
                let (names, to) = self.agent_names(to);
                self.crash_held(Held::Send { names, to }, queued).await;
            }
            Op::CrashInClaim { agent, queued } => {
                let agent = agent % self.n();
                self.crash_held(Held::Claim(agent), queued).await;
            }
            Op::AbandonedClaim { agent, to } => {
                let agent = agent % self.n();
                self.abandoned_claim(agent, to).await;
            }
            Op::Invalid(invalid) => self.invalid(invalid).await,
            Op::Fault(fault) => self.fault(fault).await,
        }
    }

    /// A valid send, its receipt and its effects.
    async fn send(
        &mut self,
        from: Who,
        names: Vec<String>,
        to: &[Who],
        kind: Kind,
        reply_to: Option<Seq>,
        large: Option<u8>,
    ) {
        let body = self.body_of("m", large);
        let message_kind = kind.draft_kind().unwrap_or(MessageKind::Message);
        let expected = self
            .model
            .expect_send(from, to, message_kind, reply_to, body.clone());
        let draft = MessageDraft {
            to: names,
            body,
            kind: kind.draft_kind(),
            reply_to,
            urgent: false,
        };
        let receipt = self
            .h
            .hub
            .post(self.origin(from), draft)
            .await
            .unwrap_or_else(|error| {
                panic!("{}: the hub refused a valid send: {error:?}", self.step)
            });
        self.check_receipt(&receipt, &expected);
        // The reply decision (`docs/design-m2.md`, section 5.3): a reply of
        // the human to a message of rule 5 answers it. The room has no
        // moderator, so no other sender decides.
        let answered = reply_to.filter(|reply_to| {
            from == Who::Human && self.model.message(*reply_to).routing == RoutingState::NeedsHuman
        });
        let seq = self.model.commit(expected);
        if let Some(answered) = answered {
            self.model.messages[usize::try_from(answered - 1).unwrap()].routing =
                RoutingState::Answered;
        }
        self.check_send_effects(seq, answered);
        self.check_message(seq).await;
        if let Some(answered) = answered {
            self.check_message(answered).await;
        }
        self.check_rows(&[], &[seq]).await;
    }

    fn check_receipt(&self, receipt: &PostReceipt, expected: &ModelMessage) {
        assert_eq!(
            receipt.seq,
            self.model.next_seq(),
            "{}: the seq of the receipt is the next seq (check 1)",
            self.step
        );
        let delivered: BTreeSet<String> = receipt.delivered_to.iter().cloned().collect();
        let names: BTreeSet<String> = expected
            .recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(delivered, names, "{}: delivered_to", self.step);
        assert_eq!(
            receipt.delivered_to.len(),
            names.len(),
            "{}: delivered_to names each recipient one time",
            self.step
        );
        assert_eq!(
            receipt.to_human,
            expected.to.contains(&Who::Human),
            "{}: to_human",
            self.step
        );
    }

    /// Commit before delivery (PRD 5): at each wake of the send of `seq`, the
    /// store already holds the message.
    fn check_woken_after_commit(&self, effects: &Effects, seq: Seq) {
        for next_seq in &effects.wake_next_seqs {
            assert!(
                *next_seq > seq,
                "{}: a wake came when next_seq was {next_seq}, before the commit of message {seq}",
                self.step
            );
        }
    }

    /// A send emits its message, the pending count of each recipient, and
    /// wakes each recipient one time (design 4.1, step 5).
    /// `answered`: the message that the send answered, which the hub emits
    /// again after the new message.
    fn check_send_effects(&self, seq: Seq, answered: Option<Seq>) {
        self.check_no_problems();
        let effects = self.take_effects();
        let mut appended = vec![(seq, BTreeSet::new())];
        if let Some(answered) = answered {
            let failed_for = self
                .model
                .failed_for(answered)
                .into_iter()
                .map(|agent| self.agents[agent].clone())
                .collect();
            appended.push((answered, failed_for));
        }
        assert_eq!(
            effects.appended, appended,
            "{}: one MessageAppended for the new message, then the answered one",
            self.step
        );
        let recipients = &self.model.message(seq).recipients;
        let mut wakes: Vec<MemberId> = recipients
            .iter()
            .map(|agent| self.agents[*agent].clone())
            .collect();
        wakes.sort();
        assert_eq!(
            effects.wakes, wakes,
            "{}: a send wakes each recipient one time",
            self.step
        );
        self.check_woken_after_commit(&effects, seq);
        for agent in recipients {
            assert!(
                effects.last_pending.contains_key(&self.agents[*agent]),
                "{}: no MemberChanged for the recipient {}",
                self.step,
                self.names[*agent]
            );
        }
        self.check_pending_events(&effects);
    }

    async fn claim(&mut self, agent: usize) {
        let input = self.model.new_input();
        let answer = self
            .h
            .hub
            .claim_deliveries(self.agents[agent].clone(), InputId::from(input.as_str()))
            .await
            .unwrap_or_else(|error| panic!("{}: the claim failed: {error:?}", self.step));
        self.check_claim(agent, &answer);
        let seqs = self.model.claim(agent, &input);
        if !seqs.is_empty() {
            self.model.open[agent].push_back(OpenInput {
                id: input,
                seqs: seqs.into_iter().collect(),
            });
        }
        // A claim emits the new pending count and wakes nobody.
        self.check_no_problems();
        let effects = self.take_effects();
        assert!(
            effects.appended.is_empty(),
            "{}: a claim appends nothing",
            self.step
        );
        assert!(
            effects.wakes.is_empty(),
            "{}: a claim wakes nobody",
            self.step
        );
        self.check_pending_events(&effects);
        self.check_rows(&[agent], &[]).await;
    }

    /// The answer of a claim (`docs/design-m2.md`, section 5.5). A paused
    /// room holds the pending deliveries: `Held(RoomPaused)`. A member with
    /// no pending delivery gets `Nothing`, also in a paused room. The room
    /// of the M1 test has no budget, no turn rows and no limit of concurrent
    /// turns that a case can reach, so no other hold comes.
    fn check_claim(&self, agent: usize, answer: &Claim) {
        let held = self.model.paused && !self.model.pending(agent).is_empty();
        match answer {
            Claim::Batch(batch) => self.check_batch(agent, batch),
            Claim::Nothing => {
                let expected = self.model.claimable(agent);
                assert!(
                    expected.is_empty() && !held,
                    "{}: the claim answered Nothing, the model has pending {expected:?} (held: {held})",
                    self.step
                );
            }
            Claim::Held(hold) => {
                assert!(
                    held,
                    "{}: the claim answered {hold:?}, but the room is not paused or the member has nothing pending",
                    self.step
                );
                assert_eq!(
                    *hold,
                    Hold {
                        reason: HoldReason::RoomPaused,
                        until: None
                    },
                    "{}: the hold of a paused room",
                    self.step
                );
            }
        }
    }

    /// The batch holds each pending delivery of the agent, in `seq` order.
    fn check_batch(&self, agent: usize, batch: &TurnBatch) {
        let expected = self.model.claimable(agent);
        let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
        // Check 6: no message of an earlier open input of the agent.
        for open in &self.model.open[agent] {
            let both: Vec<&Seq> = seqs.iter().filter(|seq| open.seqs.contains(seq)).collect();
            assert!(
                both.is_empty(),
                "{}: the claim holds the messages {both:?}, which the open input {} of {} also holds (check 6)",
                self.step,
                open.id,
                self.names[agent]
            );
        }
        assert_eq!(
            seqs, expected,
            "{}: the claim takes each pending delivery",
            self.step
        );
        assert_eq!(batch.room_name, ROOM_NAME, "{}: room_name", self.step);
        assert_eq!(
            batch.recipient_name, self.names[agent],
            "{}: recipient_name",
            self.step
        );
        for item in &batch.items {
            let message = self.model.message(item.seq);
            assert_eq!(
                item.body, message.body,
                "{}: the body of item {}",
                self.step, item.seq
            );
            assert_eq!(
                item.from_name,
                self.name(message.from),
                "{}: from_name",
                self.step
            );
            let kind = match message.from {
                Who::Human => MemberKind::Human,
                Who::Agent(_) => MemberKind::Agent,
            };
            assert_eq!(item.from_kind, kind, "{}: from_kind", self.step);
            assert_eq!(item.kind, message.kind, "{}: kind", self.step);
            assert_eq!(item.reply_to, message.reply_to, "{}: reply_to", self.step);
        }
    }

    /// The input to finish: the oldest open input, else an input that
    /// carries nothing (the last finished one, or a new one).
    fn input_to_finish(&mut self, agent: usize) -> (String, Vec<Seq>) {
        if let Some(open) = self.model.open[agent].front() {
            return (open.id.clone(), open.seqs.iter().copied().collect());
        }
        self.input_to_finish_stale(agent)
    }

    /// The inputs of one finish: the open inputs that `picks` selects, in the
    /// order of `picks`, and with `stale` (or with no open input) one input
    /// that carries nothing.
    fn inputs_to_finish(&mut self, agent: usize, picks: &[u8], stale: bool) -> Vec<String> {
        let open: Vec<String> = self.model.open[agent]
            .iter()
            .map(|open| open.id.clone())
            .collect();
        let mut inputs: Vec<String> = if open.is_empty() {
            Vec::new()
        } else {
            picks
                .iter()
                .map(|pick| open[usize::from(*pick) % open.len()].clone())
                .collect()
        };
        if stale || inputs.is_empty() {
            let (input, _) = self.input_to_finish_stale(agent);
            inputs.push(input);
        }
        inputs
    }

    /// An input that carries nothing: the last finished one, or a new one.
    fn input_to_finish_stale(&mut self, agent: usize) -> (String, Vec<Seq>) {
        let input = self.model.closed[agent]
            .clone()
            .unwrap_or_else(|| self.model.new_input());
        (input, Vec::new())
    }

    async fn finish(&mut self, agent: usize, inputs: Vec<String>, outcome: Outcome) {
        // The open deliveries that this finish names.
        let seqs: Vec<Seq> = self
            .model
            .in_turn(agent)
            .into_iter()
            .filter(|(_, input)| inputs.contains(input))
            .map(|(seq, _)| seq)
            .collect();
        let turn = format!("turn-{}", inputs[0]);
        self.h
            .hub
            .finish_inputs(
                self.agents[agent].clone(),
                inputs
                    .iter()
                    .map(|input| InputId::from(input.as_str()))
                    .collect(),
                Some(TurnId::from(turn.as_str())),
                outcome.input_outcome(),
            )
            .await
            .unwrap_or_else(|error| panic!("{}: the finish failed: {error:?}", self.step));
        let failed = self.model.finish(agent, &inputs, outcome, &turn);

        self.check_no_problems();
        let effects = self.take_effects();
        // A failed delivery shows again, with each failed recipient of its
        // message (design 4.1).
        let appended: Vec<(Seq, BTreeSet<MemberId>)> = failed
            .iter()
            .map(|seq| {
                let failed_for = self
                    .model
                    .failed_for(*seq)
                    .into_iter()
                    .map(|agent| self.agents[agent].clone())
                    .collect();
                (*seq, failed_for)
            })
            .collect();
        let mut actual = effects.appended.clone();
        actual.sort();
        assert_eq!(
            actual, appended,
            "{}: one MessageAppended with failedFor for each delivery that failed",
            self.step
        );
        // After a retry the hub wakes the member when it has a pending
        // delivery. After `Done` it does not wake (design 4.1).
        let wakes = if outcome != Outcome::Done && self.model.pending_count(agent) > 0 {
            vec![self.agents[agent].clone()]
        } else {
            Vec::new()
        };
        assert_eq!(effects.wakes, wakes, "{}: the wakes of a finish", self.step);
        self.check_pending_events(&effects);
        self.check_rows(&[agent], &seqs).await;
    }

    /// A crash while the hub waits. The new hub starts on a `paused` room
    /// when `pause`, else on a `running` room.
    async fn crash(&mut self, pause: bool) {
        let before = self.open_seqs();
        let state = if pause {
            RoomState::Paused
        } else {
            RoomState::Running
        };
        let report = self.h.crash(Some((self.room.clone(), state))).await;
        self.model.paused = pause;
        self.after_crash(report, &before).await;
    }

    /// The `seq` values of each open delivery, before a crash.
    fn open_seqs(&self) -> Vec<Seq> {
        let seqs: BTreeSet<Seq> = (0..self.n())
            .flat_map(|agent| self.model.in_turn(agent))
            .map(|(seq, _)| seq)
            .collect();
        seqs.into_iter().collect()
    }

    /// After `recover`: nothing is `in_turn`, the attempts are counted, and
    /// no committed message is lost or doubled.
    async fn after_crash(&mut self, report: RecoveryReport, open_before: &[Seq]) {
        let expected = self.model.recover();
        assert_eq!(
            report, expected,
            "{}: recover resets each open delivery and counts one attempt",
            self.step
        );
        // The new hub did nothing yet.
        self.check_no_effects();
        let agents: Vec<usize> = (0..self.n()).collect();
        self.check_rows(&agents, open_before).await;
        drop(self.check_log().await);
    }

    /// Waits until the hub reaches the hold of the test. Fails at once when
    /// the held command answers first: then the hub skipped the wake of a
    /// send or the `MemberChanged` of a claim, or refused the command.
    async fn wait_held<T: std::fmt::Debug>(
        &self,
        entered: oneshot::Receiver<()>,
        command: &mut JoinHandle<T>,
    ) {
        tokio::select! {
            biased;
            held = entered => assert!(held.is_ok(), "{}: the hold of the test was dropped", self.step),
            answer = command => {
                drop(lock(&self.h.rec.arm).take());
                panic!(
                    "{}: the held command answered {answer:?} before the hub reached the hold \
                     (the wake of a send, or the MemberChanged of a claim)",
                    self.step
                );
            }
        }
    }

    /// The hub crashes after the commit of a held command and before its
    /// answer, with `pending` commands in its queue.
    async fn crash_held(&mut self, held: Held, pending: &[QueuedCommand]) {
        if let Held::Claim(agent) = held
            && self.model.claimable(agent).is_empty()
        {
            // The claim answers `None` and emits nothing, so the hub crashes
            // while it waits.
            self.claim(agent).await;
            self.crash(self.model.paused).await;
            return;
        }
        let open_before = self.open_seqs();
        let hub = self.h.hub.clone();
        // Each branch arms the hold before it sends the command.
        #[allow(clippy::type_complexity)]
        let (entered, release, commit, mut command): (
            oneshot::Receiver<()>,
            std_mpsc::Sender<()>,
            Committed,
            JoinHandle<Result<(), HubError>>,
        ) = match held {
            Held::Send { names, to } => {
                let body = self.body("m");
                let expected = self.model.expect_send(
                    Who::Human,
                    &to,
                    MessageKind::Message,
                    None,
                    body.clone(),
                );
                let origin = self.origin(Who::Human);
                let draft = MessageDraft {
                    to: names,
                    body,
                    kind: None,
                    reply_to: None,
                    urgent: false,
                };
                let (entered, release) = self.h.rec.arm(true, HoldAt::Wake);
                let command = tokio::spawn(async move { hub.post(origin, draft).await.map(drop) });
                (
                    entered,
                    release,
                    Committed::Send(Box::new(expected)),
                    command,
                )
            }
            Held::Claim(agent) => {
                let input = self.model.new_input();
                let member = self.agents[agent].clone();
                let id = InputId::from(input.as_str());
                let (entered, release) = self.h.rec.arm(true, HoldAt::MemberChanged);
                let command =
                    tokio::spawn(async move { hub.claim_deliveries(member, id).await.map(drop) });
                (entered, release, Committed::Claim(agent, input), command)
            }
        };
        self.wait_held(entered, &mut command).await;

        // The hub is held after the commit. Queue the other commands.
        let mut queue = Vec::new();
        for queued_command in pending {
            let mut future = self.pending_command(queued_command);
            assert!(
                enqueue(&mut future).await,
                "{}: a queued command answered",
                self.step
            );
            queue.push(future);
        }
        release.send(()).unwrap();

        let answer = command.await.unwrap();
        assert!(
            matches!(answer, Err(HubError::Stopped)),
            "{}: the crashed command answered {answer:?}",
            self.step
        );
        for future in queue {
            let answer = future.await;
            assert!(
                matches!(answer, Err(HubError::Stopped)),
                "{}: a queued command answered {answer:?}",
                self.step
            );
        }
        let task = self.h.task.take().unwrap();
        let joined = task.await;
        assert!(
            joined.as_ref().is_err_and(|error| error.is_panic()),
            "{}: the hub crashed: {joined:?}",
            self.step
        );
        // The hold proves the commit: the change stays although the caller
        // got no answer. The queued commands never ran.
        let mut check = open_before;
        let sent = match commit {
            Committed::Send(expected) => {
                let seq = self.model.commit(*expected);
                check.push(seq);
                Some(seq)
            }
            Committed::Claim(agent, input) => {
                check.extend(self.model.claim(agent, &input));
                None
            }
        };
        self.check_no_problems();
        self.h.rec.take_seen();

        let report = self.h.restart(None).await;
        check.sort_unstable();
        check.dedup();
        self.after_crash(report, &check).await;
        if let Some(seq) = sent {
            self.check_message(seq).await;
        }
    }

    /// A command that never runs. It does not change the model.
    fn pending_command(&mut self, command: &QueuedCommand) -> Queued {
        let hub = self.h.hub.clone();
        match command {
            QueuedCommand::Send(agent) => {
                let who = Who::Agent(agent % self.n());
                let draft = MessageDraft {
                    to: vec![self.name(who)],
                    body: self.body("q"),
                    kind: None,
                    reply_to: None,
                    urgent: false,
                };
                let origin = self.origin(Who::Human);
                queued(async move { hub.post(origin, draft).await })
            }
            QueuedCommand::Claim(agent) => {
                let member = self.agents[agent % self.n()].clone();
                let input = InputId::from(self.model.new_input());
                queued(async move { hub.claim_deliveries(member, input).await })
            }
            QueuedCommand::Finish(agent) => {
                let agent = agent % self.n();
                let member = self.agents[agent].clone();
                let (input, _) = self.input_to_finish(agent);
                queued(async move {
                    hub.finish_inputs(member, vec![InputId::from(input)], None, InputOutcome::Done)
                        .await
                })
            }
        }
    }

    async fn abandoned_claim(&mut self, agent: usize, to: &[usize]) {
        let (names, to) = self.agent_names(to);
        let body = self.body("m");
        let expected =
            self.model
                .expect_send(Who::Human, &to, MessageKind::Message, None, body.clone());

        let (entered, release) = self.h.rec.arm(false, HoldAt::Wake);
        let hub = self.h.hub.clone();
        let origin = self.origin(Who::Human);
        let draft = MessageDraft {
            to: names,
            body,
            kind: None,
            reply_to: None,
            urgent: false,
        };
        let mut send = tokio::spawn(async move { hub.post(origin, draft).await });
        self.wait_held(entered, &mut send).await;

        // The claim is in the queue, and its caller is gone before the hub
        // handles it.
        let hub = self.h.hub.clone();
        let member = self.agents[agent].clone();
        let input = InputId::from(self.model.new_input());
        let mut claim = queued(async move { hub.claim_deliveries(member, input).await });
        assert!(
            enqueue(&mut claim).await,
            "{}: the claim answered",
            self.step
        );
        drop(claim);
        release.send(()).unwrap();

        let receipt = send
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("{}: the held send failed: {error:?}", self.step));
        self.check_receipt(&receipt, &expected);
        let seq = self.model.commit(expected);

        // A refused command after the claim: when it answers, the hub has
        // handled the claim.
        let error = self
            .h
            .hub
            .post(
                self.origin(Who::Human),
                MessageDraft {
                    to: vec!["nobody".to_owned()],
                    body: "barrier".to_owned(),
                    kind: None,
                    reply_to: None,
                    urgent: false,
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, HubError::UnknownMember { .. }),
            "{}: {error:?}",
            self.step
        );

        // The claim changed nothing: its deliveries are `pending` again with
        // no attempt, and the hub wakes the member for them (design 4.1, "Who
        // returns a claimed input").
        self.check_no_problems();
        let effects = self.take_effects();
        assert_eq!(
            effects.appended,
            vec![(seq, BTreeSet::new())],
            "{}: appended",
            self.step
        );
        let mut wakes: Vec<MemberId> = self
            .model
            .message(seq)
            .recipients
            .iter()
            .map(|recipient| self.agents[*recipient].clone())
            .collect();
        wakes.sort();
        if !self.model.claimable(agent).is_empty() {
            wakes.push(self.agents[agent].clone());
            wakes.sort();
        }
        assert_eq!(
            effects.wakes, wakes,
            "{}: the wakes of the send, and one wake of {} when the claim returned deliveries",
            self.step, self.names[agent]
        );
        self.check_woken_after_commit(&effects, seq);
        self.check_pending_events(&effects);
        self.check_message(seq).await;
        let pending = self.model.pending(agent);
        let mut seqs = pending;
        seqs.push(seq);
        seqs.sort_unstable();
        seqs.dedup();
        self.check_rows(&[agent], &seqs).await;
    }

    async fn invalid(&mut self, invalid: &Invalid) {
        let hub = self.h.hub.clone();
        let sender = |human: bool| if human { Who::Human } else { Who::Agent(0) };
        let draft = |to: Vec<String>, body: &str, reply_to: Option<Seq>| MessageDraft {
            to,
            body: body.to_owned(),
            kind: None,
            reply_to,
            urgent: false,
        };
        // A valid `to` for each sender: the human names agent 1, agent 0 names
        // the human.
        let valid_to = |human: bool| {
            vec![if human {
                "a1".to_owned()
            } else {
                HUMAN_MEMBER_NAME.to_owned()
            }]
        };
        let (answer, expected) = match invalid {
            Invalid::UnknownName { human } => (
                hub.post(
                    self.origin(sender(*human)),
                    draft(vec!["nobody".to_owned()], "x", None),
                )
                .await
                .map(drop),
                "UnknownMember",
            ),
            Invalid::EmptyBody { human } => (
                hub.post(
                    self.origin(sender(*human)),
                    draft(valid_to(*human), "", None),
                )
                .await
                .map(drop),
                "EmptyBody",
            ),
            Invalid::AgentToAll(agent) => (
                hub.post(
                    self.origin(Who::Agent(agent % self.n())),
                    draft(vec![ALL_MEMBERS.to_owned()], "x", None),
                )
                .await
                .map(drop),
                "AllNotAllowed",
            ),
            Invalid::UnknownReplyTo { human, ahead } => {
                let reply_to = self.model.next_seq() + Seq::from(*ahead);
                (
                    hub.post(
                        self.origin(sender(*human)),
                        draft(valid_to(*human), "x", Some(reply_to)),
                    )
                    .await
                    .map(drop),
                    "UnknownReplyTo",
                )
            }
            Invalid::UnknownSender => (
                hub.post(
                    PostOrigin::Member(MemberId::from("nobody")),
                    draft(valid_to(false), "x", None),
                )
                .await
                .map(drop),
                "MemberNotFound",
            ),
            Invalid::HumanEmptyTo => (
                hub.post(self.origin(Who::Human), draft(Vec::new(), "x", None))
                    .await
                    .map(drop),
                "NoRecipient",
            ),
            Invalid::ClaimUnknownMember => (
                hub.claim_deliveries(MemberId::from("nobody"), InputId::from("in-nobody"))
                    .await
                    .map(drop),
                "MemberNotFound",
            ),
            Invalid::FinishUnknownMember => (
                hub.finish_inputs(
                    MemberId::from("nobody"),
                    vec![InputId::from("in-nobody")],
                    None,
                    InputOutcome::Retry {
                        count_attempt: true,
                    },
                )
                .await,
                "MemberNotFound",
            ),
            Invalid::BodyTooLarge { human } => (
                hub.post(
                    self.origin(sender(*human)),
                    draft(valid_to(*human), &"y".repeat(MAX_BODY + 1), None),
                )
                .await
                .map(drop),
                "BodyTooLarge",
            ),
            Invalid::ControlCharacter { human } => (
                hub.post(
                    self.origin(sender(*human)),
                    draft(valid_to(*human), "a\u{1}b", None),
                )
                .await
                .map(drop),
                "InvalidArguments",
            ),
            Invalid::System { human } => (
                hub.post(
                    self.origin(sender(*human)),
                    MessageDraft {
                        kind: Some(MessageKind::System),
                        ..draft(valid_to(*human), "x", None)
                    },
                )
                .await
                .map(drop),
                "KindNotAllowed",
            ),
        };
        let error = answer
            .err()
            .unwrap_or_else(|| panic!("{}: the hub accepted the command", self.step));
        let name = match &error {
            HubError::UnknownMember { .. } => "UnknownMember",
            HubError::EmptyBody => "EmptyBody",
            HubError::AllNotAllowed => "AllNotAllowed",
            HubError::UnknownReplyTo(_) => "UnknownReplyTo",
            HubError::MemberNotFound(_) => "MemberNotFound",
            HubError::NoRecipient => "NoRecipient",
            HubError::BodyTooLarge { .. } => "BodyTooLarge",
            HubError::InvalidArguments(_) => "InvalidArguments",
            HubError::KindNotAllowed(_) => "KindNotAllowed",
            _ => "another error",
        };
        assert_eq!(name, expected, "{}: the error {error:?}", self.step);
        // A refused command changes nothing.
        self.check_no_effects();
        self.check_rows(&[], &[]).await;
    }

    async fn fault(&mut self, fault: &Fault) {
        let agents: Vec<usize> = (0..self.n()).collect();
        let answer = match fault {
            Fault::Message(to) | Fault::Delivery(to) => {
                let (names, _) = self.agent_names(to);
                let prefix = if matches!(fault, Fault::Message(_)) {
                    "fault-m-"
                } else {
                    "fault-d-"
                };
                let draft = MessageDraft {
                    to: names,
                    body: self.body(prefix),
                    kind: None,
                    reply_to: None,
                    urgent: false,
                };
                Some(
                    self.h
                        .hub
                        .post(self.origin(Who::Human), draft)
                        .await
                        .map(drop),
                )
            }
            Fault::Claim(agent) => {
                let agent = agent % self.n();
                let input = format!("fault-{}", self.model.new_input());
                let answer = self
                    .h
                    .hub
                    .claim_deliveries(self.agents[agent].clone(), InputId::from(input))
                    .await;
                if self.model.claimable(agent).is_empty() {
                    // The update changes no row, so the trigger does not fire.
                    // A paused room holds pending deliveries before the
                    // claim (`docs/design-m2.md`, section 5.5; issue #220).
                    let held = self.model.paused && !self.model.pending(agent).is_empty();
                    assert!(
                        if held {
                            matches!(
                                answer,
                                Ok(ai_chatrooms::hub::Claim::Held(ai_chatrooms::model::Hold {
                                    reason: ai_chatrooms::model::HoldReason::RoomPaused,
                                    until: None,
                                }))
                            )
                        } else {
                            matches!(answer, Ok(ai_chatrooms::hub::Claim::Nothing))
                        },
                        "{}: {answer:?}",
                        self.step
                    );
                    None
                } else {
                    Some(answer.map(drop))
                }
            }
            Fault::Finish(agent) => {
                let agent = agent % self.n();
                let (input, seqs) = self.input_to_finish(agent);
                let answer = self
                    .h
                    .hub
                    .finish_inputs(
                        self.agents[agent].clone(),
                        vec![InputId::from(input)],
                        Some(TurnId::from(format!("fault-turn-{}", self.bodies))),
                        InputOutcome::Done,
                    )
                    .await;
                if seqs.is_empty() {
                    assert!(answer.is_ok(), "{}: {answer:?}", self.step);
                    None
                } else {
                    Some(answer)
                }
            }
        };
        if let Some(answer) = answer {
            assert!(
                matches!(answer, Err(HubError::Store(_))),
                "{}: a failed write answers a store error: {answer:?}",
                self.step
            );
        }
        // A failed transaction changes nothing: no seq, no delivery, no
        // event and no wake.
        self.check_no_effects();
        self.check_rows(&agents, &[]).await;
    }

    /// The drain: each agent finishes its open inputs with `Done`, then
    /// claims and finishes with `Done` until a claim answers `None`.
    async fn drain(&mut self) {
        if self.model.paused {
            self.step = "drain: the room runs again".to_owned();
            self.crash(false).await;
        }
        for agent in 0..self.n() {
            self.step = format!("drain of {}", self.names[agent]);
            // One finish for each open input, as a supervisor at the end of a
            // turn with steered inputs.
            let open: Vec<String> = self.model.open[agent]
                .iter()
                .map(|open| open.id.clone())
                .collect();
            if !open.is_empty() {
                self.finish(agent, open, Outcome::Done).await;
            }
            loop {
                let had_pending = !self.model.claimable(agent).is_empty();
                self.claim(agent).await;
                if !had_pending {
                    break;
                }
                let (input, _) = self.input_to_finish(agent);
                self.finish(agent, vec![input], Outcome::Done).await;
            }
        }
    }

    /// The checks of issue #73 after the drain.
    async fn check_end(&self) {
        let rows = self.check_log().await;
        for row in &rows {
            self.check_message_row(row);
            for delivery in self.check_deliveries(row.seq).await {
                let at = format!("message {} for {}", row.seq, delivery.recipient);
                // Check 2.
                assert!(
                    matches!(delivery.state, DeliveryState::Done | DeliveryState::Failed),
                    "after the drain the delivery of {at} is {:?}, not done or failed (check 2)",
                    delivery.state
                );
                // Check 3.
                if delivery.state == DeliveryState::Failed {
                    assert_eq!(
                        delivery.attempts, ATTEMPTS_TO_FAIL,
                        "a failed delivery of {at} has {ATTEMPTS_TO_FAIL} attempts (check 3)"
                    );
                } else {
                    assert!(
                        delivery.attempts < ATTEMPTS_TO_FAIL,
                        "a done delivery of {at} has fewer than {ATTEMPTS_TO_FAIL} attempts (check 3)"
                    );
                }
                // Check 4.
                assert_ne!(
                    delivery.recipient, row.from,
                    "the sender of {at} has a delivery of its own message (check 4)"
                );
                assert_ne!(
                    delivery.recipient, self.human,
                    "the human has a delivery of {at} (check 4)"
                );
            }
        }
    }
}

/// The last line of defence against a hang: a case that runs longer than
/// this fails with its operations. A normal case takes well under 1 s. No
/// assertion depends on this time.
const CASE_LIMIT: Duration = Duration::from_secs(30);

/// Runs one case with `CASE_LIMIT`. On a hang, writes the case to the
/// standard error (past the capture of libtest, which shows the output of a
/// test only when the whole binary ends) and fails.
fn run_with_limit<F: Future<Output = ()>>(case: &dyn std::fmt::Debug, test: F) {
    let runtime = runtime();
    let done = runtime.block_on(async { tokio::time::timeout(CASE_LIMIT, test).await });
    if done.is_err() {
        // A held hub task can block a worker thread: do not wait for it.
        runtime.shutdown_background();
        let text = format!(
            "hub_property: a case did not end in {CASE_LIMIT:?}; the hub or the test hangs.\n\
             The case: {case:#?}\n"
        );
        let _ = std::io::Write::write_all(&mut std::io::stderr(), text.as_bytes());
        panic!("{text}");
    }
}

async fn run_case(case: Case) {
    let mut runner = Runner::start(case.agents).await;
    for (index, op) in case.ops.iter().enumerate() {
        runner.run(index, op).await;
    }
    runner.drain().await;
    runner.step = "the end".to_owned();
    runner.check_end().await;
    runner.check_no_problems();
    runner.h.close().await;
}

proptest! {
    #![proptest_config(config(DEFAULT_CASES))]

    /// PRD 13: for interleaved sends, turn completions and simulated crashes,
    /// `seq` has no gaps, and each delivery ends `done` or `failed`.
    #[test]
    fn interleaved_sends_turns_and_crashes_keep_seq_and_the_deliveries_correct(case in case()) {
        run_with_limit(&case.clone(), run_case(case));
    }
}

/// Each held operation alone, as a fixed case. A hub that skips the wake of
/// the held send, or refuses it, must fail these cases at once, and not
/// hang (review of PR #118, round 1, P1-1).
#[test]
fn each_held_operation_alone_ends_with_an_answer_or_a_failure() {
    let cases = [
        vec![Op::CrashInWake {
            to: vec![0],
            queued: vec![QueuedCommand::Claim(0)],
        }],
        // With 2 agents, agent 2 is agent 0: the send names a0 two times.
        vec![Op::CrashInWake {
            to: vec![0, 2],
            queued: Vec::new(),
        }],
        vec![Op::AbandonedClaim {
            agent: 0,
            to: vec![1],
        }],
        vec![Op::AbandonedClaim {
            agent: 0,
            to: vec![0],
        }],
        vec![
            Op::HumanSend {
                to: Targets::All,
                fyi: false,
                reply_to: None,
                large: None,
            },
            Op::CrashInClaim {
                agent: 1,
                queued: vec![QueuedCommand::Send(0)],
            },
        ],
    ];
    for ops in cases {
        let case = Case { agents: 2, ops };
        run_with_limit(&case.clone(), run_case(case));
    }
}

/// A human send of one large body (an index into `LARGE_BODIES`) to the
/// first agent.
fn large_send(index: u8) -> Op {
    Op::HumanSend {
        to: Targets::Named(vec![(0, false)]),
        fyi: false,
        reply_to: None,
        large: Some(index),
    }
}

/// The edges of the size limit of a claim (design 3.3), as fixed cases: the
/// random cases seldom make a sum of exactly `CLAIM_LIMIT`.
#[test]
fn a_claim_takes_bodies_up_to_exactly_the_limit_and_the_rest_later() {
    assert_eq!(2 * LARGE_BODIES[0], CLAIM_LIMIT);
    assert_eq!(4 * LARGE_BODIES[1], CLAIM_LIMIT);
    let claim = Op::Claim { agent: 0 };
    let cases = [
        // Two bodies of 32 KiB: exactly the limit, one claim.
        vec![large_send(0), large_send(0), claim.clone()],
        // Four bodies of 16 KiB, then a fifth for the next claim.
        vec![
            large_send(1),
            large_send(1),
            large_send(1),
            large_send(1),
            large_send(1),
            claim.clone(),
            claim.clone(),
        ],
        // Three bodies over the limit: two claims, in `seq` order.
        vec![large_send(2), large_send(2), large_send(2), claim.clone()],
    ];
    for ops in cases {
        let case = Case { agents: 2, ops };
        run_with_limit(&case.clone(), run_case(case));
    }
}

// ----- Sends from 4 tasks at the same time -----

/// One send of the concurrent test: the room, the sender (0 is the human, 1
/// and 2 are the agents) and the recipient (an agent index, or the human for
/// an agent when `to_human`).
#[derive(Debug, Clone)]
struct ConcurrentSend {
    room: usize,
    sender: usize,
    to: usize,
    to_human: bool,
}

fn concurrent_send() -> impl Strategy<Value = ConcurrentSend> {
    (0..2usize, 0..3usize, 0..2usize, any::<bool>()).prop_map(|(room, sender, to, to_human)| {
        ConcurrentSend {
            room,
            sender,
            to,
            to_human,
        }
    })
}

/// What one task saw: the room, the `seq`, the body and the recipient of each
/// acknowledged send, in the order of the task.
type Acked = Vec<(usize, Seq, String, Option<usize>)>;

async fn run_concurrent(plans: Vec<Vec<ConcurrentSend>>) {
    let h = Harness::open().await;
    let names = vec!["a0".to_owned(), "a1".to_owned()];
    let mut rooms = Vec::new();
    for name in ["left", "right"] {
        rooms.push(h.room(name, &names).await);
    }
    let rooms = Arc::new(rooms);
    let start = Arc::new(tokio::sync::Barrier::new(plans.len()));

    let tasks: Vec<JoinHandle<Acked>> = plans
        .into_iter()
        .enumerate()
        .map(|(task, plan)| {
            let (hub, rooms, start) = (h.hub.clone(), Arc::clone(&rooms), Arc::clone(&start));
            tokio::spawn(async move {
                start.wait().await;
                let mut acked = Vec::new();
                for (n, send) in plan.into_iter().enumerate() {
                    let (room, _, agents) = &rooms[send.room];
                    let (origin, to, recipient) = if send.sender == 0 {
                        let origin = PostOrigin::Human { room: room.clone() };
                        (origin, format!("a{}", send.to), Some(send.to))
                    } else {
                        let from = send.sender - 1;
                        let origin = PostOrigin::Member(agents[from].clone());
                        if send.to_human {
                            (origin, HUMAN_MEMBER_NAME.to_owned(), None)
                        } else {
                            (origin, format!("a{}", 1 - from), Some(1 - from))
                        }
                    };
                    let body = format!("t{task}-{n}");
                    let draft = MessageDraft {
                        to: vec![to],
                        body: body.clone(),
                        kind: None,
                        reply_to: None,
                        urgent: false,
                    };
                    let receipt = hub.post(origin, draft).await.unwrap();
                    acked.push((send.room, receipt.seq, body, recipient));
                }
                acked
            })
        })
        .collect();

    let mut by_room: Vec<BTreeMap<Seq, (String, Option<usize>)>> = vec![BTreeMap::new(); 2];
    for task in tasks {
        let acked = task.await.unwrap();
        for room in 0..2 {
            let seqs: Vec<Seq> = acked
                .iter()
                .filter(|(at, ..)| *at == room)
                .map(|(_, seq, ..)| *seq)
                .collect();
            assert!(
                seqs.windows(2).all(|pair| pair[0] < pair[1]),
                "the sends of one task keep their order in room {room}: {seqs:?}"
            );
        }
        for (room, seq, body, recipient) in acked {
            let old = by_room[room].insert(seq, (body, recipient));
            assert!(old.is_none(), "two sends got seq {seq} in room {room}");
        }
    }

    let problems = h.rec.take_problems();
    assert!(
        problems.is_empty(),
        "the hooks found broken rules: {problems:#?}"
    );
    let seen = h.rec.take_seen();
    let mut wakes: BTreeMap<MemberId, usize> = BTreeMap::new();
    for seen in &seen {
        if let Seen::Wake { member, .. } = seen {
            *wakes.entry(member.clone()).or_default() += 1;
        }
    }

    for (index, (room, _, agents)) in rooms.iter().enumerate() {
        let acked = &by_room[index];
        let count = Seq::try_from(acked.len()).unwrap();
        let expected: Vec<Seq> = (1..=count).collect();
        assert_eq!(
            acked.keys().copied().collect::<Vec<_>>(),
            expected,
            "the acknowledged seq values of room {index} are 1 to n"
        );
        // The events of one room come in `seq` order. The hook checked the
        // commit before each one.
        let appended: Vec<Seq> = seen
            .iter()
            .filter_map(|seen| match seen {
                Seen::Appended { room: at, seq, .. } if at == room => Some(*seq),
                _ => None,
            })
            .collect();
        assert_eq!(
            appended, expected,
            "the MessageAppended events of room {index} in seq order"
        );

        let rows = h
            .store()
            .messages(room, Some(0), u32::MAX, None)
            .await
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
            expected,
            "the log of room {index} is 1 to n"
        );
        let mut deliveries_of = vec![0usize; agents.len()];
        for row in &rows {
            let (body, recipient) = &acked[&row.seq];
            assert_eq!(
                row.body, *body,
                "message {} of room {index} has the body of its receipt",
                row.seq
            );
            let actual: Vec<MemberId> = h
                .store()
                .deliveries(room, row.seq)
                .await
                .unwrap()
                .into_iter()
                .map(|delivery| delivery.recipient)
                .collect();
            let expected: Vec<MemberId> = recipient
                .iter()
                .map(|agent| agents[*agent].clone())
                .collect();
            assert_eq!(
                actual, expected,
                "the deliveries of message {} of room {index}",
                row.seq
            );
            if let Some(agent) = recipient {
                deliveries_of[*agent] += 1;
            }
        }
        for (agent, count) in deliveries_of.into_iter().enumerate() {
            assert_eq!(
                wakes.get(&agents[agent]).copied().unwrap_or(0),
                count,
                "a{agent} of room {index} gets one wake for each delivery"
            );
        }
    }
    h.close().await;
}

proptest! {
    #![proptest_config(concurrent_config())]

    /// Sends from 4 tasks on a multi-thread runtime: the `seq` values of each
    /// room have no gap, the sends of each task keep their order, and the
    /// events of each room come in `seq` order, each one after its commit.
    #[test]
    fn sends_from_four_tasks_keep_the_seq_order_of_each_room(
        plans in vec(vec(concurrent_send(), 1..=25), 4),
    ) {
        run_with_limit(&plans.clone(), run_concurrent(plans));
    }
}

// ===== M2: the moderator, the room lifecycle and the guardrails =====
//
// Issue #229 (`docs/design-m2.md`, section 12). A second model plays a room
// with an optional moderator and random settings against the real hub, with
// a manual wall clock. The operations: sends of the human and the agents
// (with the reply decision and duplicates), claims, finishes, route,
// dismiss, Continue, the close proposal, pause, resume, close, reopen, the
// remove of a member, new settings, time that passes (the routing timeout
// and the turn rate) and crashes.
//
// After each operation the test reads each row of the room with its own
// SQLite connection and compares it with the model: the room, the members,
// each message, each delivery, each decision and each turn row. It also
// compares the answer, the wakes and the pending count of each
// `MemberChanged` event. Then it checks liveness: an idle agent whose claim
// the gate opens has a wake (or a timer of its turn rate hold) that makes
// the supervisor claim (review of PR #240). At the end a drain plays the
// supervisor and the human until nothing is pending: `seq` has no gaps and
// each delivery is `done` or `failed`.
//
// Each wake comes after the last commit of its command (`docs/design-m2.md`,
// section 5.2): at the wake the store already holds the `next_seq`, the
// pending count of the member and the decision rows that the model expects
// after the operation. A crash comes between two commands (`Op2::Crash`), or
// between the two writes of a command with two writes (`Op2::Split`): the
// decision or the reply and `close_decided`, the remove of the moderator and
// the escalation, the close proposal message and the proposal (issue #262).
//
// The store and the hub use the same manual clock (`Store::open_with_clock`,
// issue #262). So the `created_at` of a message and the `started_at` of a
// turn row are the manual time, and the duplicate check and the turn rate
// apply in the whole case, also after a large step of the clock.

/// The count of cases of the M2 test when `HUB_PROPERTY_CASES` is not set.
const M2_DEFAULT_CASES: u32 = 128;
/// The count of cases of the M2 test is this part of `HUB_PROPERTY_CASES`.
const M2_DIVISOR: u32 = 4;
/// The highest count of agents in the room of the M2 test.
const M2_MAX_AGENTS: usize = 4;
const SECOND: UnixMillis = 1_000;
/// The window of the turn rate (PRD 7.5, "Turns per agent per hour").
const HOUR: UnixMillis = 3_600 * SECOND;
/// The steps of the manual clock. Some sums of a few steps are near the
/// duplicate window (60 s) and the turn rate window (1 h). The store stamps
/// the rows with the same clock, so a result does not change from run to run.
const STEPS: [UnixMillis; 4] = [7 * SECOND, 95 * SECOND, 310 * SECOND, 3_700 * SECOND];

fn m2_config() -> ProptestConfig {
    let base = config(M2_DEFAULT_CASES * M2_DIVISOR);
    ProptestConfig {
        cases: (base.cases / M2_DIVISOR).max(1),
        ..base
    }
}

/// A name in a `to` or a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    Agent(usize),
    Human,
    All,
}

/// Who calls a decision or a close proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caller {
    Human,
    /// The agent with `is_moderator` (agent 0 in a room with no moderator),
    /// also when it is removed.
    Moderator,
    Agent(usize),
}

/// Indexes into the values of each setting (`settings_of`).
#[derive(Debug, Clone, Copy)]
struct SettingsPick {
    depth_cap: u8,
    turns: u8,
    concurrent: u8,
    budget: u8,
    duplicate: bool,
    short_timeout: bool,
}

fn settings_of(pick: SettingsPick) -> RoomSettings {
    let at = |values: &[u32], index: u8| values[usize::from(index) % values.len()];
    // A budget holds before the turn rate, so most rooms have none: then
    // the turn rate holds too.
    let budgets = [None, None, None, Some(1), Some(3)];
    RoomSettings {
        depth_cap: at(&[1, 1, 2, 100], pick.depth_cap),
        turns_per_agent_per_hour: at(&[1, 1, 2, 600], pick.turns),
        concurrent_turns: at(&[1, 2, 3, 16], pick.concurrent),
        turn_budget: budgets[usize::from(pick.budget) % budgets.len()],
        duplicate_window_secs: if pick.duplicate { 60 } else { 0 },
        routing_timeout_secs: if pick.short_timeout { 30 } else { 300 },
        moderator_turns_per_hour: 120,
        waiting_per_agent: 5,
    }
}

#[derive(Debug, Clone)]
enum Op2 {
    /// `from`: `None` for the human. `repeat`: send the body and the names
    /// of the last send of the same sender again (the duplicate check).
    Send {
        from: Option<usize>,
        to: Vec<To>,
        fyi: bool,
        reply_to: Option<u8>,
        repeat: bool,
    },
    /// `start`: the supervisor writes a turn row for the batch.
    Claim {
        agent: usize,
        start: bool,
    },
    /// One whole turn of the agent: a claim, and with a batch a send to
    /// `to` in the turn (`to` empty: no send) and the end of the turn. It
    /// makes chains of messages, so that the depth cap and the re-flag
    /// come often. `decide`: the moderator decides one `needs_routing`
    /// item of its batch in the turn (a pick and a route, `None` for a
    /// dismiss), as it does through the bus.
    Turn {
        agent: usize,
        to: Vec<To>,
        outcome: Outcome,
        decide: Option<(u8, Option<Vec<To>>)>,
    },
    Finish {
        agent: usize,
        outcome: Outcome,
        picks: Vec<u8>,
    },
    /// `route`: `None` for a dismiss. `undecided`: pick an undecided
    /// message when one exists.
    Decide {
        by: Caller,
        pick: u8,
        undecided: bool,
        route: Option<Vec<To>>,
        note: bool,
    },
    /// `capped`: pick a capped message when one exists.
    Continue {
        pick: u8,
        capped: bool,
    },
    ProposeClose {
        by: Caller,
    },
    AnswerClose {
        accept: bool,
    },
    Room(RoomAction),
    Remove {
        agent: usize,
    },
    Settings(SettingsPick),
    Advance(u8),
    Crash,
    /// The second write of a command fails, then the hub crashes: about the
    /// state of a crash between the two commits (issue #262).
    Split(Split),
    // M3 (#286). The test plays the actor: it makes the supervisor writes
    // of each step, in the order of the machine.
    /// A running turn asks for a permission: a row of the tray
    /// (`docs/design-m3.md`, section 7.3). `agent` names one of the agents
    /// whose turn runs.
    Ask {
        agent: usize,
        key: u8,
    },
    /// One whole turn with requests: a send of the human to the agent, a
    /// claim, a request for each entry of `answers` with that answer (4 and
    /// more: no answer), then the end: 0 done, 1 a counted retry, 2 Stop
    /// turn, 3 no end (the turn runs on), 4 a crash of the core while the
    /// requests are open.
    AskTurn {
        agent: usize,
        answers: Vec<u8>,
        end: u8,
    },
    /// The human answers a request: 0 allow once, 1 always allow, 2 deny,
    /// 3 deny and stop the turn. `pick` names a row.
    Answer {
        pick: u8,
        answer: u8,
    },
    /// The CLI closes a request with no answer.
    CloseRequest {
        pick: u8,
    },
    /// The human revokes an "Always allow" rule (`pick` names a row).
    Revoke {
        pick: u8,
    },
    /// Stop turn (section 10.2): the deliveries of the turn are `done`.
    StopTurn {
        agent: usize,
    },
    /// A compaction step (section 8.3): the event, `ResetSeen` with the
    /// revisions of the card (`lag` makes them older), then the measure.
    /// `crash`: the core crashes after step 0 or 1. `fail`: the step fails.
    Compact {
        agent: usize,
        lag: u8,
        crash: Option<u8>,
        fail: bool,
    },
    /// An Edit (section 10.1). `change` names the part that changes.
    Edit {
        agent: usize,
        change: u8,
    },
    /// A restart with handoff (section 8.6) up to step `steps % 4`: the
    /// handoff turn, the note, the new row, its first turn. `crash`: the
    /// core crashes after the last step.
    Handoff {
        agent: usize,
        steps: u8,
        crash: bool,
    },
    /// The next start of the actor of the agent (section 6.5): it completes
    /// an adoption, a handoff or a Start fresh that waits. `lost` (#306):
    /// the CLI does not know a `restarted` session that is not ready; the
    /// actor ends its row and starts a new session. `Some(true)`: a crash
    /// after the end of the row.
    Resume {
        agent: usize,
        lost: Option<bool>,
    },
    /// Start fresh (section 9.4). `crash`: after the end of the old row.
    StartFresh {
        agent: usize,
        crash: bool,
    },
    /// The human adds an agent that adopts a session (section 9.2).
    /// `known`: the ID of a session that the app knows.
    Adopt {
        pick: u8,
        known: bool,
    },
    // M4 (#331; `docs/design-m4.md`, sections 7.4, 7.6 and 8.3). The test
    // plays the actor of the steer and the delete command.
    /// An urgent post. `from`: `None` for the human; the hub refuses an
    /// agent.
    Urgent {
        from: Option<usize>,
        to: Vec<To>,
        fyi: bool,
        reply_to: Option<u8>,
    },
    /// The urgent claim of a steer into the running turn of an agent
    /// (`agent` names one of the agents whose turn runs).
    UrgentClaim {
        agent: usize,
    },
    /// The end of the open steers of an agent: 0 the running turn takes
    /// them (one `FinishInputs` with the turn input), 1 the CLI cancels them
    /// (back with no attempt and no turn), 2 the CLI holds them as its next
    /// turn, which completes, 3 that held turn ends interrupted (back with
    /// no attempt, the turn does not count), 4 the process exits (the turn
    /// input counts an attempt, the steer does not), 5 Stop turn with the
    /// steers not started (cancelled, then the turn ends).
    SteerEnd {
        agent: usize,
        end: u8,
    },
    /// One whole steer: a turn of the agent (a send of the human and a
    /// claim, when no turn runs), with `normal` a message that is not
    /// urgent to it while the turn runs (the urgent claim must leave it),
    /// an urgent post of the human to it, the urgent claim, and the end
    /// end `end % STEER_TURN_ENDS` of `SteerEnd`. With an end of
    /// [`STEER_TURN_OPEN`] or more, the steer stays open, and `then` picks
    /// the operation that meets it directly ([`SteerThen`]). The later
    /// operations of the case also meet it.
    SteerTurn {
        agent: usize,
        normal: bool,
        end: u8,
        then: SteerThen,
    },
    /// Delete room. `close`: the human closes the room first.
    Delete {
        close: bool,
    },
}

/// A command with two writes, for `Op2::Split`.
#[derive(Debug, Clone)]
enum Split {
    /// The human decides an undecided message (`route`: `None` for a
    /// dismiss), and `close_decided` fails.
    Decide { pick: u8, route: Option<Vec<To>> },
    /// The human replies to an undecided message, and `close_decided` fails.
    Reply { pick: u8, to: Vec<To> },
    /// The remove of the moderator, and each escalation fails.
    RemoveModerator,
    /// The close proposal of the moderator, and the write of the proposal
    /// fails after its message.
    ProposeClose,
}

impl Split {
    /// The flag of `SPLIT_TRIGGERS` that fails the second write.
    fn flag(&self) -> &'static str {
        match self {
            Self::Decide { .. } | Self::Reply { .. } => "close_decided",
            Self::RemoveModerator => "escalate",
            Self::ProposeClose => "close_proposal",
        }
    }
}

#[derive(Debug, Clone)]
struct Case2 {
    agents: usize,
    moderator: Option<usize>,
    settings: SettingsPick,
    ops: Vec<Op2>,
}

fn settings_pick() -> impl Strategy<Value = SettingsPick> {
    (
        any::<u8>(),
        any::<u8>(),
        any::<u8>(),
        any::<u8>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(depth_cap, turns, concurrent, budget, duplicate, short_timeout)| SettingsPick {
                depth_cap,
                turns,
                concurrent,
                budget,
                duplicate,
                short_timeout,
            },
        )
}

fn op2() -> impl Strategy<Value = Op2> {
    let agent = || 0..M2_MAX_AGENTS;
    let name = || {
        prop_oneof![
            6 => (0..M2_MAX_AGENTS).prop_map(To::Agent),
            1 => Just(To::Human),
            1 => Just(To::All),
        ]
    };
    let outcome = prop_oneof![
        3 => Just(Outcome::Done),
        2 => Just(Outcome::CountedRetry),
        1 => Just(Outcome::UncountedRetry),
    ];
    let caller = prop_oneof![
        3 => Just(Caller::Human),
        3 => Just(Caller::Moderator),
        1 => (0..M2_MAX_AGENTS).prop_map(Caller::Agent),
    ];
    let proposer = prop_oneof![
        3 => Just(Caller::Moderator),
        1 => (0..M2_MAX_AGENTS).prop_map(Caller::Agent),
    ];
    // A closed room refuses most operations, so a reopen comes soon.
    let action = prop_oneof![
        3 => Just(RoomAction::Pause),
        3 => Just(RoomAction::Resume),
        1 => Just(RoomAction::Close),
        5 => Just(RoomAction::Reopen),
    ];
    prop_oneof![
        7 => (
            proptest::option::weighted(0.6, agent()),
            vec(name(), 0..=3),
            proptest::bool::weighted(0.1),
            proptest::option::weighted(0.25, any::<u8>()),
            proptest::bool::weighted(0.15),
        )
            .prop_map(|(from, to, fyi, reply_to, repeat)| Op2::Send { from, to, fyi, reply_to, repeat }),
        4 => (agent(), proptest::bool::weighted(0.85))
            .prop_map(|(agent, start)| Op2::Claim { agent, start }),
        6 => (
            agent(),
            vec(name(), 0..=2),
            outcome.clone(),
            proptest::option::weighted(
                0.6,
                (any::<u8>(), proptest::option::weighted(0.5, vec(name(), 1..=2))),
            ),
        )
            .prop_map(|(agent, to, outcome, decide)| Op2::Turn { agent, to, outcome, decide }),
        4 => (agent(), outcome, vec(any::<u8>(), 1..=2))
            .prop_map(|(agent, outcome, picks)| Op2::Finish { agent, outcome, picks }),
        4 => (
            caller,
            any::<u8>(),
            proptest::bool::weighted(0.85),
            proptest::option::weighted(0.6, vec(name(), 1..=2)),
            any::<bool>(),
        )
            .prop_map(|(by, pick, undecided, route, note)| Op2::Decide { by, pick, undecided, route, note }),
        3 => (any::<u8>(), proptest::bool::weighted(0.95))
            .prop_map(|(pick, capped)| Op2::Continue { pick, capped }),
        2 => proposer.prop_map(|by| Op2::ProposeClose { by }),
        2 => proptest::bool::weighted(0.6).prop_map(|accept| Op2::AnswerClose { accept }),
        3 => action.prop_map(Op2::Room),
        1 => agent().prop_map(|agent| Op2::Remove { agent }),
        1 => settings_pick().prop_map(Op2::Settings),
        2 => any::<u8>().prop_map(Op2::Advance),
        1 => Just(Op2::Crash),
        1 => prop_oneof![
            2 => (any::<u8>(), proptest::option::weighted(0.5, vec(name(), 1..=2)))
                .prop_map(|(pick, route)| Split::Decide { pick, route }),
            1 => (any::<u8>(), vec(name(), 0..=1)).prop_map(|(pick, to)| Split::Reply { pick, to }),
            1 => Just(Split::RemoveModerator),
            1 => Just(Split::ProposeClose),
        ]
        .prop_map(Op2::Split),
    ]
}

/// #286: the M3 operations of the test.
fn m3_op() -> impl Strategy<Value = Op2> {
    let agent = || 0..M2_MAX_AGENTS;
    prop_oneof![
        3 => (agent(), any::<u8>()).prop_map(|(agent, key)| Op2::Ask { agent, key }),
        5 => (agent(), vec(0..6u8, 1..=3), 0..5u8)
            .prop_map(|(agent, answers, end)| Op2::AskTurn { agent, answers, end }),
        4 => (any::<u8>(), 0..4u8).prop_map(|(pick, answer)| Op2::Answer { pick, answer }),
        1 => any::<u8>().prop_map(|pick| Op2::CloseRequest { pick }),
        1 => any::<u8>().prop_map(|pick| Op2::Revoke { pick }),
        2 => agent().prop_map(|agent| Op2::StopTurn { agent }),
        3 => (
            agent(),
            any::<u8>(),
            proptest::option::weighted(0.3, 0..2u8),
            proptest::bool::weighted(0.2),
        )
            .prop_map(|(agent, lag, crash, fail)| Op2::Compact { agent, lag, crash, fail }),
        3 => (agent(), any::<u8>()).prop_map(|(agent, change)| Op2::Edit { agent, change }),
        3 => (agent(), any::<u8>(), proptest::bool::weighted(0.4))
            .prop_map(|(agent, steps, crash)| Op2::Handoff { agent, steps, crash }),
        2 => (agent(), proptest::option::weighted(0.4, proptest::bool::weighted(0.3)))
            .prop_map(|(agent, lost)| Op2::Resume { agent, lost }),
        1 => (agent(), proptest::bool::weighted(0.3))
            .prop_map(|(agent, crash)| Op2::StartFresh { agent, crash }),
        1 => (any::<u8>(), proptest::bool::weighted(0.5))
            .prop_map(|(pick, known)| Op2::Adopt { pick, known }),
    ]
}

/// The count of the ends of `Op2::SteerTurn`: the six ends of `SteerEnd`
/// (0 to 5), and four that leave the steer open (6 to 9).
const STEER_TURN_ENDS: u8 = 10;
/// The first end of `Op2::SteerTurn` that leaves the steer open.
const STEER_TURN_OPEN: u8 = 6;

/// The operation directly after a `SteerTurn` that leaves its steer open.
#[derive(Debug, Clone, Copy)]
enum SteerThen {
    /// No operation: the next operations of the case meet the steer.
    Nothing,
    Crash,
    StopTurn,
    Remove,
    Room(RoomAction),
    Delete,
}

fn steer_then() -> impl Strategy<Value = SteerThen> {
    prop_oneof![
        1 => Just(SteerThen::Nothing),
        1 => Just(SteerThen::Crash),
        1 => Just(SteerThen::StopTurn),
        1 => Just(SteerThen::Remove),
        1 => Just(SteerThen::Room(RoomAction::Close)),
        1 => Just(SteerThen::Room(RoomAction::Pause)),
        1 => Just(SteerThen::Delete),
    ]
}

/// #331: the M4 operations of the test.
fn m4_op() -> impl Strategy<Value = Op2> {
    let agent = || 0..M2_MAX_AGENTS;
    let name = || {
        prop_oneof![
            6 => (0..M2_MAX_AGENTS).prop_map(To::Agent),
            1 => Just(To::Human),
            1 => Just(To::All),
        ]
    };
    prop_oneof![
        4 => (
            proptest::option::weighted(0.1, agent()),
            vec(name(), 0..=2),
            proptest::bool::weighted(0.1),
            proptest::option::weighted(0.2, any::<u8>()),
        )
            .prop_map(|(from, to, fyi, reply_to)| Op2::Urgent { from, to, fyi, reply_to }),
        3 => agent().prop_map(|agent| Op2::UrgentClaim { agent }),
        3 => (agent(), any::<u8>()).prop_map(|(agent, end)| Op2::SteerEnd { agent, end }),
        10 => (agent(), any::<bool>(), any::<u8>(), steer_then())
            .prop_map(|(agent, normal, end, then)| Op2::SteerTurn { agent, normal, end, then }),
        1 => proptest::bool::weighted(0.8).prop_map(|close| Op2::Delete { close }),
    ]
}

/// #331: the M2, M3 and M4 operations, interleaved.
fn case4() -> impl Strategy<Value = Case2> {
    (
        2..=M2_MAX_AGENTS,
        proptest::option::weighted(0.5, 0..M2_MAX_AGENTS),
        settings_pick(),
        vec(prop_oneof![3 => op2(), 1 => m3_op(), 4 => m4_op()], 1..=40),
    )
        .prop_map(|(agents, moderator, settings, ops)| Case2 {
            agents,
            moderator: moderator.map(|index| index % agents),
            settings,
            ops,
        })
}

/// #286: the M2 operations and the M3 operations, interleaved.
fn case3() -> impl Strategy<Value = Case2> {
    (
        2..=M2_MAX_AGENTS,
        proptest::option::weighted(0.5, 0..M2_MAX_AGENTS),
        settings_pick(),
        vec(prop_oneof![3 => op2(), 2 => m3_op()], 1..=40),
    )
        .prop_map(|(agents, moderator, settings, ops)| Case2 {
            agents,
            moderator: moderator.map(|index| index % agents),
            settings,
            ops,
        })
}

fn case2() -> impl Strategy<Value = Case2> {
    (
        2..=M2_MAX_AGENTS,
        proptest::option::weighted(0.75, 0..M2_MAX_AGENTS),
        settings_pick(),
        vec(op2(), 1..=40),
    )
        .prop_map(|(agents, moderator, settings, ops)| Case2 {
            agents,
            moderator: moderator.map(|index| index % agents),
            settings,
            ops,
        })
}

// ----- The M2 model -----

#[derive(Debug, Clone, PartialEq, Eq)]
struct Del2 {
    state: DeliveryState,
    attempts: u32,
    input: Option<String>,
    turn: Option<String>,
    needs_routing: bool,
    reflagged: bool,
    routed_by: Option<Who>,
    route_note: Option<String>,
}

impl Del2 {
    fn new(needs_routing: bool) -> Self {
        Self {
            state: DeliveryState::Pending,
            attempts: 0,
            input: None,
            turn: None,
            needs_routing,
            reflagged: false,
            routed_by: None,
            route_note: None,
        }
    }
}

#[derive(Debug, Clone)]
struct Msg2 {
    from: Who,
    to: Vec<Who>,
    kind: MessageKind,
    body: String,
    reply_to: Option<Seq>,
    depth: u32,
    routing: RoutingState,
    /// The time of the manual clock at the post: the store stamps the row
    /// with the clock of the hub.
    created_at: UnixMillis,
    decision: Option<(Who, &'static str)>,
    /// M4 (#331): `messages.urgent`.
    urgent: bool,
}

#[derive(Debug, Clone)]
struct Turn2 {
    id: String,
    member: usize,
    /// The time of the manual clock at the start of the turn.
    started_at: UnixMillis,
    counted: bool,
}

/// The room events that move a routing deadline (`docs/design-m2.md`,
/// section 5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ev {
    Closed,
    Reopened,
    Continued(Seq),
}

#[derive(Debug, Clone)]
struct RoomEv {
    kind: Ev,
    at: UnixMillis,
    at_seq: Seq,
}

#[derive(Debug, Clone)]
struct Open2 {
    id: String,
    turn: Option<String>,
    /// #286: the revisions of the parts that the batch carried (roster,
    /// brief, prompt). `finish_revs` raises `seen` to them at `Done`.
    carried: [Option<u32>; 3],
    /// M4 (#331): the batch of an urgent claim (a steer), not of a turn.
    urgent: bool,
    /// M4 (#331): the `seq` of each item of the batch.
    items: Vec<Seq>,
}

/// What the claim gate gives (`docs/design-m2.md`, section 5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// No pending delivery that starts a turn, a closed room, or a removed
    /// member.
    Nothing,
    Paused,
    /// The turn budget is used: the claim pauses the room.
    PauseRoom,
    Busy,
    TurnLimit(UnixMillis),
    Open,
}

/// The answer of a command, by name, for the comparison with the hub.
fn error_name(error: &HubError) -> String {
    match error {
        HubError::RoomClosed => "RoomClosed".to_owned(),
        HubError::UnknownMember { .. } => "UnknownMember".to_owned(),
        HubError::AllNotAllowed => "AllNotAllowed".to_owned(),
        HubError::NoRecipient => "NoRecipient".to_owned(),
        HubError::MemberNotFound(_) => "MemberNotFound".to_owned(),
        HubError::InvalidArguments(_) => "InvalidArguments".to_owned(),
        HubError::DuplicateSend { .. } => "DuplicateSend".to_owned(),
        HubError::NotModerator => "NotModerator".to_owned(),
        HubError::NotUndecided { seq, state } => format!("NotUndecided({seq}, {state})"),
        HubError::AlreadyDecided { seq, .. } => format!("AlreadyDecided({seq})"),
        HubError::NoRouteTarget => "NoRouteTarget".to_owned(),
        HubError::UnknownSeq(seq) => format!("UnknownSeq({seq})"),
        HubError::CloseProposalOpen(seq) => format!("CloseProposalOpen({seq})"),
        HubError::InvalidRoomState { state } => format!("InvalidRoomState({state})"),
        HubError::TurnBudgetReached { budget } => format!("TurnBudgetReached({budget})"),
        HubError::SessionInUse => "SessionInUse".to_owned(),
        other => format!("another error: {other:?}"),
    }
}

#[derive(Debug)]
struct Model2 {
    n: usize,
    /// The agent with `is_moderator`, also when it is removed.
    moderator: Option<usize>,
    removed: Vec<bool>,
    settings: RoomSettings,
    state: RoomState,
    pause_reason: Option<PauseReason>,
    turns_used: u32,
    close_proposal: Option<Seq>,
    messages: Vec<Msg2>,
    deliveries: BTreeMap<(Seq, usize), Del2>,
    open: Vec<VecDeque<Open2>>,
    last_turn_depth: Vec<Option<u32>>,
    turns: Vec<Turn2>,
    events: Vec<RoomEv>,
    deadlines: BTreeMap<Seq, UnixMillis>,
    /// `slot_waiters` of the hub, in order.
    waiters: VecDeque<usize>,
    /// The state of each agent row.
    agent_state: Vec<String>,
    /// The supervisor: a wake (or the end of a turn, or a start) came after
    /// the last claim, so the actor claims.
    armed: Vec<bool>,
    /// The supervisor: the time of a turn rate hold, at which the actor
    /// claims again.
    timer: Vec<Option<UnixMillis>>,
    now: UnixMillis,
    inputs: u64,
}

impl Model2 {
    fn active_moderator(&self) -> Option<usize> {
        self.moderator.filter(|agent| !self.removed[*agent])
    }

    fn len(&self) -> Seq {
        Seq::try_from(self.messages.len()).unwrap()
    }

    fn msg(&self, seq: Seq) -> &Msg2 {
        &self.messages[usize::try_from(seq - 1).unwrap()]
    }

    fn msg_mut(&mut self, seq: Seq) -> &mut Msg2 {
        &mut self.messages[usize::try_from(seq - 1).unwrap()]
    }

    fn is_undecided(&self, seq: Seq) -> bool {
        let message = self.msg(seq);
        message.decision.is_none()
            && matches!(
                message.routing,
                RoutingState::NeedsRouting | RoutingState::NeedsHuman
            )
    }

    fn timeout(&self) -> UnixMillis {
        UnixMillis::from(self.settings.routing_timeout_secs) * SECOND
    }

    /// The pending deliveries of the agent that start a turn: a re-flagged
    /// one does not (PRD 7.3, #244).
    fn pending_count(&self, agent: usize) -> u32 {
        let count = self
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::Pending && !del.reflagged
            })
            .count();
        u32::try_from(count).unwrap()
    }

    /// The members with an `in_turn` delivery: the turn slots of the room.
    fn slots(&self) -> BTreeSet<usize> {
        self.deliveries
            .iter()
            .filter(|(_, del)| del.state == DeliveryState::InTurn)
            .map(|((_, recipient), _)| *recipient)
            .collect()
    }

    fn in_turn_depths(&self, agent: usize) -> Vec<u32> {
        self.deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::InTurn
            })
            .map(|((seq, _), _)| self.msg(*seq).depth)
            .collect()
    }

    /// PRD 7.1: 0 for the human. For an agent: 1 plus the highest depth of
    /// its `in_turn` deliveries, else of its last delivery turn, else 1.
    fn depth_of(&self, from: Who) -> u32 {
        match from {
            Who::Human => 0,
            Who::Agent(agent) => {
                1 + self
                    .in_turn_depths(agent)
                    .into_iter()
                    .max()
                    .or(self.last_turn_depth[agent])
                    .unwrap_or(0)
            }
        }
    }

    /// The `pending` `needs_routing` rows of the moderator whose message has
    /// a decision: `close_decided` sets them `done` with no turn
    /// (`docs/design-m2.md`, section 5.4). Returns the count.
    fn close_decided(&mut self, moderator: usize) -> usize {
        let decided: Vec<Seq> = self
            .deliveries
            .iter()
            .filter(|((seq, recipient), del)| {
                *recipient == moderator
                    && del.state == DeliveryState::Pending
                    && del.needs_routing
                    && self.msg(*seq).decision.is_some()
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        for seq in &decided {
            self.deliveries.get_mut(&(*seq, moderator)).unwrap().state = DeliveryState::Done;
        }
        decided.len()
    }

    /// The turn starts of the agent that the turn rate counts now: counted
    /// rows in the last hour, oldest first.
    fn turn_starts(&self, agent: usize) -> Vec<UnixMillis> {
        let since = self.now.saturating_sub(HOUR);
        let mut starts: Vec<UnixMillis> = self
            .turns
            .iter()
            .filter(|turn| {
                turn.member == agent
                    && turn.counted
                    && turn.started_at >= since
                    && turn.started_at + HOUR > self.now
            })
            .map(|turn| turn.started_at)
            .collect();
        starts.sort_unstable();
        starts
    }

    /// The gate of a claim of the agent, after `close_decided`
    /// (`docs/design-m2.md`, section 5.5): the room state, the budget, the
    /// turn rate, the concurrency.
    fn gate(&self, agent: usize) -> Gate {
        if self.removed[agent] {
            return Gate::Nothing;
        }
        let moderator = self.moderator == Some(agent);
        let pending = self
            .deliveries
            .iter()
            .filter(|((seq, recipient), del)| {
                *recipient == agent
                    && del.state == DeliveryState::Pending
                    && !del.reflagged
                    && !(moderator && del.needs_routing && self.msg(*seq).decision.is_some())
            })
            .count();
        if pending == 0 {
            return Gate::Nothing;
        }
        match self.state {
            RoomState::Closed => return Gate::Nothing,
            RoomState::Paused => return Gate::Paused,
            RoomState::Running => {}
        }
        let slots = self.slots();
        let running = u32::try_from(slots.len()).unwrap();
        if let Some(budget) = self.settings.turn_budget {
            if self.turns_used >= budget {
                return Gate::PauseRoom;
            }
            if self.turns_used + running >= budget {
                return Gate::Busy;
            }
        }
        let starts = self.turn_starts(agent);
        let limit = usize::try_from(self.settings.turns_per_agent_per_hour).unwrap();
        if starts.len() >= limit {
            return Gate::TurnLimit(starts[starts.len() - limit] + HOUR);
        }
        let others = slots.iter().filter(|slot| **slot != agent).count();
        if others >= usize::try_from(self.settings.concurrent_turns).unwrap() {
            return Gate::Busy;
        }
        Gate::Open
    }

    /// The deadline of an undecided message after a restart, a reopen or a
    /// new timeout (`docs/design-m2.md`, section 5.4, `wait_deadline`).
    fn wait_deadline(&self, seq: Seq) -> UnixMillis {
        let continued = self
            .events
            .iter()
            .enumerate()
            .rev()
            .find(|(_, event)| event.kind == Ev::Continued(seq));
        let (start, after) = match continued {
            Some((index, event)) => (event.at, Some(index)),
            None => (self.msg(seq).created_at, None),
        };
        let mut closed_time = 0;
        let mut closed_at: Option<UnixMillis> = None;
        for (index, event) in self.events.iter().enumerate() {
            if after.is_some_and(|after| index <= after) || event.at_seq < seq {
                continue;
            }
            match event.kind {
                Ev::Closed => {
                    closed_at.get_or_insert(event.at);
                }
                Ev::Reopened => {
                    if let Some(at) = closed_at.take() {
                        closed_time += event.at - at;
                    }
                }
                Ev::Continued(_) => {}
            }
        }
        start + self.timeout() + closed_time
    }

    /// The deadlines of the room again: each `needs_routing` message. With
    /// no active moderator each one is due now.
    fn rearm(&mut self) {
        let has_moderator = self.active_moderator().is_some();
        let seqs: Vec<Seq> = (1..=self.len())
            .filter(|seq| self.msg(*seq).routing == RoutingState::NeedsRouting)
            .collect();
        self.deadlines = seqs
            .into_iter()
            .map(|seq| {
                let at = if has_moderator {
                    self.wait_deadline(seq)
                } else {
                    self.now
                };
                (seq, at)
            })
            .collect();
    }

    /// The timer of the hub: each due deadline goes, and a message that is
    /// still `needs_routing` goes to `needs_human` (PRD 7.3).
    fn fire_due(&mut self) {
        let due: Vec<Seq> = self
            .deadlines
            .iter()
            .filter(|(_, at)| **at <= self.now)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in due {
            self.deadlines.remove(&seq);
            if self.state != RoomState::Closed
                && self.msg(seq).routing == RoutingState::NeedsRouting
            {
                self.msg_mut(seq).routing = RoutingState::NeedsHuman;
            }
        }
    }

    fn event(&mut self, kind: Ev) {
        self.events.push(RoomEv {
            kind,
            at: self.now,
            at_seq: self.len(),
        });
    }

    fn active_agents(&self) -> Vec<usize> {
        (0..self.n).filter(|agent| !self.removed[*agent]).collect()
    }
}

// ----- The M3 model (#286) -----

/// One row of `approvals`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Appr3 {
    id: String,
    agent: usize,
    permission: String,
    state: ApprovalState,
    remember: bool,
    revoked: bool,
}

/// One row of `sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sess3 {
    id: String,
    vendor: String,
    origin: SessionOrigin,
    ended: bool,
    note: Option<String>,
    ready: bool,
}

/// What `start_facts` gives: the open row (vendor, origin, ready), the
/// session to adopt and the handoff note.
type Facts3 = (
    Option<(String, SessionOrigin, bool)>,
    Option<String>,
    Option<String>,
);

/// The supervisor tables of the M3 operations, and the room events of the
/// supervisor.
#[derive(Debug, Default)]
struct Model3 {
    approvals: Vec<Appr3>,
    /// The session rows of each agent, oldest first. A row ends before the
    /// next one opens, so the last ended row is the newest one.
    sessions: Vec<Vec<Sess3>>,
    /// `members.adopt_session` of each agent.
    adopt: Vec<Option<String>>,
    /// The room events of the M3 kinds, in order.
    events: Vec<RoomEventKind>,
    /// Makes each permission ID, vendor ID, turn ID and note new.
    counter: u64,
}

impl Model3 {
    fn next(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{}", self.counter)
    }

    fn open_row(&self, agent: usize) -> Option<&Sess3> {
        self.sessions[agent].iter().find(|row| !row.ended)
    }

    fn open_row_mut(&mut self, agent: usize) -> Option<&mut Sess3> {
        self.sessions[agent].iter_mut().find(|row| !row.ended)
    }

    /// `start_facts` as `docs/design-m3.md`, section 4.2 states it.
    fn facts(&self, agent: usize) -> Facts3 {
        let rows = &self.sessions[agent];
        let open = self
            .open_row(agent)
            .map(|row| (row.vendor.clone(), row.origin, row.ready));
        let pending = open
            .as_ref()
            .is_none_or(|(_, origin, ready)| *origin == SessionOrigin::Restarted && !ready);
        let note = rows
            .iter()
            .rev()
            .find(|row| row.ended)
            .and_then(|row| row.note.clone())
            .filter(|_| pending);
        let adopt = self.adopt[agent].clone().filter(|_| rows.is_empty());
        (open, adopt, note)
    }

    /// The app knows the session: a row of any member has it, or an active
    /// member adopts it (`Store::session_owner`).
    fn knows(&self, vendor: &str, removed: &[bool]) -> bool {
        self.sessions
            .iter()
            .flatten()
            .any(|row| row.vendor == vendor)
            || self
                .adopt
                .iter()
                .enumerate()
                .any(|(agent, adopt)| !removed[agent] && adopt.as_deref() == Some(vendor))
    }
}

// ----- The rows of the room, read with a connection of the test -----

/// One delivery row, with names for the members.
type DelRow = (
    Seq,
    String,
    String,
    u32,
    Option<String>,
    Option<String>,
    bool,
    bool,
    Option<String>,
    Option<String>,
);

/// One message row, with names for the members: seq, from, to, kind, body,
/// reply_to, depth, routing state.
type MsgRow = (
    Seq,
    String,
    Vec<String>,
    String,
    String,
    Option<Seq>,
    u32,
    String,
);

#[derive(Debug, PartialEq, Eq)]
struct Rows {
    room: (String, Option<String>, Seq, u32, Option<Seq>),
    /// Name, state, removed.
    members: Vec<(String, String, bool)>,
    messages: Vec<MsgRow>,
    deliveries: Vec<DelRow>,
    /// Seq, decided by, action.
    decisions: Vec<(Seq, String, String)>,
    /// ID, member, counted.
    turns: Vec<(String, String, bool)>,
}

struct Runner2 {
    h: Harness,
    clock: Arc<ManualClock>,
    raw: sqlx::SqliteConnection,
    room: RoomId,
    human: MemberId,
    agents: Vec<MemberId>,
    names: Vec<String>,
    /// The newest session row of each agent: the row of its turns. An
    /// adopted agent has none before its first start.
    sessions: Vec<Option<SessionRowId>>,
    model: Model2,
    bodies: u64,
    /// The last committed send of each sender: its names and its body.
    last_sent: BTreeMap<Who, (Vec<String>, String)>,
    step: String,
    /// `Op2::Split` runs: the second write of the command fails.
    split: bool,
    /// #286: the approvals, the sessions and the room events of M3.
    m3: Model3,
    /// #331: the agents whose `urgent` the hub calls in the operation, in
    /// any order. `check` takes it.
    urgents: Vec<usize>,
    /// #331: the operation deletes the room: `room://deleted` comes.
    deleting: bool,
    /// #331: the room is deleted. Each later operation is a command that
    /// the hub must refuse with no change.
    deleted: bool,
}

impl Runner2 {
    async fn start(case: &Case2) -> Self {
        let start = SystemClock.now();
        let clock = Arc::new(ManualClock::new(start));
        let h = Harness::open_with(Some(Arc::clone(&clock))).await;
        h.rec.any_wake.store(true, Ordering::Relaxed);
        let names: Vec<String> = (0..case.agents).map(|index| format!("a{index}")).collect();
        let settings = settings_of(case.settings);
        let (room, human, agents) = h
            .room_with(ROOM_NAME, &names, case.moderator, settings)
            .await;
        let mut sessions = Vec::new();
        for (index, agent) in agents.iter().enumerate() {
            let session = h
                .store()
                .supervisor()
                .open_session(
                    agent,
                    &SessionId::from(format!("session-{index}")),
                    SessionOrigin::Started,
                    Route::Subscription,
                    0,
                )
                .await
                .unwrap();
            sessions.push(Some(session));
        }
        let raw = {
            use sqlx::Connection;
            let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&h.path);
            sqlx::SqliteConnection::connect_with(&options)
                .await
                .unwrap()
        };
        let n = case.agents;
        let m3 = Model3 {
            sessions: sessions
                .iter()
                .enumerate()
                .map(|(index, id)| {
                    vec![Sess3 {
                        id: id.as_ref().unwrap().as_str().to_owned(),
                        vendor: format!("session-{index}"),
                        origin: SessionOrigin::Started,
                        ended: false,
                        note: None,
                        ready: false,
                    }]
                })
                .collect(),
            adopt: vec![None; n],
            ..Model3::default()
        };
        let model = Model2 {
            n,
            moderator: case.moderator,
            removed: vec![false; n],
            settings,
            state: RoomState::Running,
            pause_reason: None,
            turns_used: 0,
            close_proposal: None,
            messages: Vec::new(),
            deliveries: BTreeMap::new(),
            open: vec![VecDeque::new(); n],
            last_turn_depth: vec![None; n],
            turns: Vec::new(),
            events: Vec::new(),
            deadlines: BTreeMap::new(),
            waiters: VecDeque::new(),
            agent_state: Vec::new(),
            // The supervisor starts each actor, and each one claims.
            armed: vec![true; n],
            timer: vec![None; n],
            now: start,
            inputs: 0,
        };
        let mut runner = Self {
            h,
            clock,
            raw,
            room,
            human,
            agents,
            names,
            sessions,
            model,
            bodies: 0,
            last_sent: BTreeMap::new(),
            step: "start".to_owned(),
            split: false,
            m3,
            urgents: Vec::new(),
            deleting: false,
            deleted: false,
        };
        // The state of each agent row after the creation of the room.
        let rows = runner.read_rows().await;
        runner.model.agent_state = rows
            .members
            .iter()
            .filter(|(name, _, _)| name != HUMAN_MEMBER_NAME)
            .map(|(_, state, _)| state.clone())
            .collect();
        runner.h.rec.take_seen();
        runner.check(&[]).await;
        runner
    }

    fn n(&self) -> usize {
        self.model.n
    }

    fn name(&self, who: Who) -> String {
        match who {
            Who::Human => HUMAN_MEMBER_NAME.to_owned(),
            Who::Agent(agent) => self.names[agent].clone(),
        }
    }

    fn who(&self, id: &str) -> Who {
        if self.human.0 == id {
            return Who::Human;
        }
        let agent = self
            .agents
            .iter()
            .position(|agent| agent.0 == id)
            .unwrap_or_else(|| panic!("{}: the member {id} is not in the room", self.step));
        Who::Agent(agent)
    }

    fn name_of_id(&self, id: &str) -> String {
        self.name(self.who(id))
    }

    fn origin(&self, who: Who) -> PostOrigin {
        match who {
            Who::Human => PostOrigin::Human {
                room: self.room.clone(),
            },
            Who::Agent(agent) => PostOrigin::Member(self.agents[agent].clone()),
        }
    }

    fn body(&mut self, prefix: &str) -> String {
        self.bodies += 1;
        format!("{prefix}{}", self.bodies)
    }

    fn new_input(&mut self) -> String {
        self.model.inputs += 1;
        format!("in-{}", self.model.inputs)
    }

    /// The name of one entry of a `to` or a route.
    fn to_name(&self, to: To) -> String {
        match to {
            To::Agent(index) => self.names[index % self.n()].clone(),
            To::Human => HUMAN_MEMBER_NAME.to_owned(),
            To::All => ALL_MEMBERS.to_owned(),
        }
    }

    // ----- The rows -----

    async fn read_rows(&mut self) -> Rows {
        let room_id = self.room.0.clone();
        let room: (String, Option<String>, Seq, i64, Option<Seq>) = sqlx::query_as(
            "SELECT state, pause_reason, next_seq, turns_used, close_proposal_seq \
             FROM rooms WHERE id = ?",
        )
        .bind(&room_id)
        .fetch_one(&mut self.raw)
        .await
        .unwrap();
        let members: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT name, state, removed_at IS NOT NULL FROM members \
             WHERE room_id = ? ORDER BY name",
        )
        .bind(&room_id)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        #[allow(clippy::type_complexity)]
        let messages: Vec<(
            Seq,
            String,
            String,
            String,
            String,
            Option<Seq>,
            i64,
            String,
        )> = sqlx::query_as(
            "SELECT seq, from_member, to_json, kind, body, reply_to, depth, routing_state \
                 FROM messages WHERE room_id = ? ORDER BY seq",
        )
        .bind(&room_id)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        #[allow(clippy::type_complexity)]
        let deliveries: Vec<(
            Seq,
            String,
            String,
            i64,
            Option<String>,
            Option<String>,
            bool,
            bool,
            Option<String>,
            Option<String>,
        )> = sqlx::query_as(
            "SELECT seq, recipient, state, attempts, input_id, turn_id, needs_routing, \
               reflagged, routed_by, route_note FROM deliveries WHERE room_id = ?",
        )
        .bind(&room_id)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        let decisions: Vec<(Seq, String, String)> = sqlx::query_as(
            "SELECT seq, decided_by, action FROM routing_decisions WHERE room_id = ? ORDER BY seq",
        )
        .bind(&room_id)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        let turns: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT t.id, t.member_id, t.counted FROM turns t \
             JOIN members m ON m.id = t.member_id WHERE m.room_id = ? ORDER BY t.id",
        )
        .bind(&room_id)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();

        let ids = |text: &str| -> Vec<String> {
            serde_json::from_str::<Vec<String>>(text)
                .unwrap()
                .iter()
                .map(|id| self.name_of_id(id))
                .collect()
        };
        let mut deliveries: Vec<DelRow> = deliveries
            .into_iter()
            .map(|row| {
                (
                    row.0,
                    self.name_of_id(&row.1),
                    row.2,
                    u32::try_from(row.3).unwrap(),
                    row.4,
                    row.5,
                    row.6,
                    row.7,
                    row.8.map(|id| self.name_of_id(&id)),
                    row.9,
                )
            })
            .collect();
        deliveries.sort();
        Rows {
            room: (
                room.0,
                room.1,
                room.2,
                u32::try_from(room.3).unwrap(),
                room.4,
            ),
            members,
            messages: messages
                .into_iter()
                .map(|row| {
                    (
                        row.0,
                        self.name_of_id(&row.1),
                        ids(&row.2),
                        row.3,
                        row.4,
                        row.5,
                        u32::try_from(row.6).unwrap(),
                        row.7,
                    )
                })
                .collect(),
            deliveries,
            decisions: decisions
                .into_iter()
                .map(|(seq, by, action)| (seq, self.name_of_id(&by), action))
                .collect(),
            turns: turns
                .into_iter()
                .map(|(id, member, counted)| (id, self.name_of_id(&member), counted))
                .collect(),
        }
    }

    /// The rows that the model gives.
    fn expected_rows(&self) -> Rows {
        let model = &self.model;
        let mut members: Vec<(String, String, bool)> = (0..self.n())
            .map(|agent| {
                (
                    self.names[agent].clone(),
                    model.agent_state[agent].clone(),
                    model.removed[agent],
                )
            })
            .collect();
        members.push((HUMAN_MEMBER_NAME.to_owned(), "idle".to_owned(), false));
        members.sort();
        let mut deliveries: Vec<DelRow> = model
            .deliveries
            .iter()
            .map(|((seq, agent), del)| {
                (
                    *seq,
                    self.names[*agent].clone(),
                    del.state.as_str().to_owned(),
                    del.attempts,
                    del.input.clone(),
                    del.turn.clone(),
                    del.needs_routing,
                    del.reflagged,
                    del.routed_by.map(|who| self.name(who)),
                    del.route_note.clone(),
                )
            })
            .collect();
        deliveries.sort();
        let mut turns: Vec<(String, String, bool)> = model
            .turns
            .iter()
            .map(|turn| {
                (
                    turn.id.clone(),
                    self.names[turn.member].clone(),
                    turn.counted,
                )
            })
            .collect();
        turns.sort();
        Rows {
            room: (
                model.state.as_str().to_owned(),
                model.pause_reason.map(|reason| reason.as_str().to_owned()),
                model.len() + 1,
                model.turns_used,
                model.close_proposal,
            ),
            members,
            messages: model
                .messages
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    (
                        Seq::try_from(index).unwrap() + 1,
                        self.name(message.from),
                        message.to.iter().map(|who| self.name(*who)).collect(),
                        message.kind.as_str().to_owned(),
                        message.body.clone(),
                        message.reply_to,
                        message.depth,
                        message.routing.as_str().to_owned(),
                    )
                })
                .collect(),
            deliveries,
            decisions: model
                .messages
                .iter()
                .enumerate()
                .filter_map(|(index, message)| {
                    message.decision.map(|(by, action)| {
                        (
                            Seq::try_from(index).unwrap() + 1,
                            self.name(by),
                            action.to_owned(),
                        )
                    })
                })
                .collect(),
            turns,
        }
    }

    /// The rows of the store are the rows of the model, and the checks of
    /// issue #229 hold.
    async fn check_rows(&mut self) {
        let rows = self.read_rows().await;
        let expected = self.expected_rows();
        // Readable parts first: a failure names the part.
        assert_eq!(
            rows.room, expected.room,
            "{}: the room row (state, pause reason, next_seq, turns_used, close proposal)",
            self.step
        );
        let seqs: Vec<Seq> = rows.messages.iter().map(|row| row.0).collect();
        let no_gap: Vec<Seq> = (1..rows.room.2).collect();
        assert_eq!(
            seqs, no_gap,
            "{}: the seq values are 1 to n with no gap, and next_seq is n + 1",
            self.step
        );
        assert_eq!(
            rows.messages, expected.messages,
            "{}: the messages",
            self.step
        );
        assert_eq!(
            rows.decisions, expected.decisions,
            "{}: the decisions",
            self.step
        );
        assert_eq!(
            rows.deliveries, expected.deliveries,
            "{}: the deliveries",
            self.step
        );
        assert_eq!(rows.members, expected.members, "{}: the members", self.step);
        assert_eq!(rows.turns, expected.turns, "{}: the turn rows", self.step);

        // Issue #229: no delivery of a removed member stays `pending`.
        for row in &rows.deliveries {
            let removed = rows
                .members
                .iter()
                .any(|(name, _, removed)| *name == row.1 && *removed);
            assert!(
                !(removed && row.2 == DeliveryState::Pending.as_str()),
                "{}: the removed member {} has a pending delivery of message {}",
                self.step,
                row.1,
                row.0
            );
        }
        // Issue #229: a decided message has exactly one decision row, and a
        // message with no decision has none.
        for message in &rows.messages {
            let decided = [
                RoutingState::Routed,
                RoutingState::Dismissed,
                RoutingState::Answered,
            ]
            .iter()
            .any(|state| state.as_str() == message.7);
            let count = rows
                .decisions
                .iter()
                .filter(|row| row.0 == message.0)
                .count();
            assert_eq!(
                count,
                usize::from(decided),
                "{}: message {} is {} and has {count} decision rows",
                self.step,
                message.0,
                message.7
            );
            // Section 5.4 (review of PR #257, P2-1, and of PR #261): a
            // decided message has no `pending` `needs_routing` delivery.
            // Each decision closes the `pending` ones, and a retry,
            // `recover` and a remove close a row that was `in_turn` at the
            // decision. Such a row would get no turn, and a later remove
            // would fail it. In `Op2::Split` the close fails, and the crash
            // that follows makes `recover` close it.
            if decided && !self.split {
                let open = rows.deliveries.iter().any(|row| {
                    row.0 == message.0 && row.2 == DeliveryState::Pending.as_str() && row.6
                });
                assert!(
                    !open,
                    "{}: the decided message {} has a pending needs_routing delivery",
                    self.step, message.0
                );
            }
        }
    }

    /// The effects of the operation: the problems of the hooks, the wakes
    /// and the last pending count of each member.
    fn check_effects(&mut self, wakes: Vec<usize>) {
        let problems = self.h.rec.take_problems();
        assert!(
            problems.is_empty(),
            "{}: the hooks found broken rules: {problems:#?}",
            self.step
        );
        let mut seen_wakes = Vec::new();
        let mut seen_urgents: Vec<String> = Vec::new();
        let mut deleted = 0;
        let mut last_pending: BTreeMap<MemberId, u32> = BTreeMap::new();
        let decided = self
            .model
            .messages
            .iter()
            .filter(|message| message.decision.is_some())
            .count();
        for seen in self.h.rec.take_seen() {
            match seen {
                Seen::Urgent { member, pending } => {
                    // Design-m4 7.4: after the commit of the post, and after
                    // the wakes of the same post. Only an urgent post calls
                    // `urgent`, and its message is the last one of the model.
                    let name = self.name_of_id(&member.0);
                    let seq = self.model.len();
                    assert!(
                        pending.contains(&seq),
                        "{}: urgent({name}) came, but the store has no pending delivery of message {seq} for it (pending urgent: {pending:?})",
                        self.step
                    );
                    seen_urgents.push(name);
                }
                Seen::Deleted { room } => {
                    assert_eq!(
                        room, self.room,
                        "{}: room://deleted of another room",
                        self.step
                    );
                    deleted += 1;
                }
                Seen::Wake { .. } if !seen_urgents.is_empty() => {
                    panic!(
                        "{}: a wake came after an urgent call; the hub calls urgent after the wakes of the post",
                        self.step
                    );
                }
                Seen::Wake {
                    member,
                    next_seq,
                    pending,
                    decisions,
                } => {
                    // The wake comes after the last commit of its command
                    // (review of PR #261, P3-4): the store holds the rows of
                    // the model after the operation.
                    let name = self.name_of_id(&member.0);
                    let Who::Agent(agent) = self.who(&member.0) else {
                        panic!("{}: a wake of the human", self.step);
                    };
                    let at_wake = (next_seq, pending, decisions);
                    let after = (
                        self.model.len() + 1,
                        self.model.pending_count(agent),
                        decided,
                    );
                    assert_eq!(
                        at_wake, after,
                        "{}: at the wake of {name} the store has (next_seq, pending count, decisions) {at_wake:?}, not the values after the commit {after:?}",
                        self.step
                    );
                    seen_wakes.push(member);
                }
                Seen::Pending { member, count } => {
                    last_pending.insert(member, count);
                }
                Seen::Appended { room, .. } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                }
            }
        }
        let mut expected: Vec<String> = wakes
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        expected.sort();
        let mut actual: Vec<String> = seen_wakes.iter().map(|id| self.name_of_id(&id.0)).collect();
        actual.sort();
        assert_eq!(actual, expected, "{}: the wakes", self.step);
        // #331: one `urgent` for each agent delivery of an urgent post, and
        // none else; one `room://deleted` for a delete.
        let mut expected: Vec<String> = std::mem::take(&mut self.urgents)
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        expected.sort();
        seen_urgents.sort();
        assert_eq!(seen_urgents, expected, "{}: the urgent calls", self.step);
        assert_eq!(
            deleted,
            usize::from(std::mem::take(&mut self.deleting)),
            "{}: the room://deleted events",
            self.step
        );
        for member in &seen_wakes {
            if let Who::Agent(agent) = self.who(&member.0) {
                self.model.armed[agent] = true;
            }
        }
        for (member, count) in last_pending {
            let Who::Agent(agent) = self.who(&member.0) else {
                panic!("{}: MemberChanged for the human", self.step);
            };
            assert_eq!(
                count,
                self.model.pending_count(agent),
                "{}: the last MemberChanged of {} shows a wrong pending count",
                self.step,
                self.names[agent]
            );
        }
    }

    /// Liveness (review of PR #240): an idle active agent with pending
    /// deliveries in a running room gets a claim. When the gate opens, or
    /// when the claim would pause the room for the budget or write a turn
    /// rate hold, the agent has a wake since its last claim, the end of its
    /// turn, or a timer of a turn rate hold. When it waits for a turn slot,
    /// it is in `slot_waiters`. Else no claim comes: its deliveries wait for
    /// ever, or the room stays `running` with a used budget and the human
    /// sees no reason.
    fn check_liveness(&self) {
        for agent in self.model.active_agents() {
            if !self.model.open[agent].is_empty() {
                continue;
            }
            let gate = self.model.gate(agent);
            let claims = self.model.armed[agent] || self.model.timer[agent].is_some();
            let ok = match gate {
                Gate::Open | Gate::PauseRoom | Gate::TurnLimit(_) => claims,
                Gate::Busy => claims || self.model.waiters.contains(&agent),
                Gate::Nothing | Gate::Paused => true,
            };
            assert!(
                ok,
                "{}: {} is idle with {} pending deliveries and the gate {gate:?}, but nothing makes it claim (no wake since its last claim)",
                self.step,
                self.names[agent],
                self.model.pending_count(agent)
            );
        }
    }

    /// The end of each operation: a barrier command, so that the hub handled
    /// each due deadline (the timer goes before the next command), then the
    /// checks.
    async fn check(&mut self, wakes: &[usize]) {
        self.h
            .hub
            .mark_read(self.room.clone(), 0)
            .await
            .unwrap_or_else(|error| panic!("{}: the barrier failed: {error:?}", self.step));
        self.model.fire_due();
        self.check_effects(wakes.to_vec());
        // #286: the actors that the hub stopped.
        self.stop_actors().await;
        self.check_rows().await;
        self.check_liveness();
        self.check_m3().await;
        self.check_m4().await;
    }

    /// #331: the urgent flag of each message, and the batches.
    ///
    /// - An urgent delivery is in at most one batch: the open batches of an
    ///   agent (turns and steers) have no urgent item in common. A message
    ///   that is not urgent can be in two: the moderator claims a
    ///   `needs_routing` delivery, the human routes the message to the
    ///   moderator during that turn, and the next claim of the moderator
    ///   takes the message again while the first batch is open (M2
    ///   behaviour; the M2 runner checks each claim against the model).
    /// - A steer batch holds only deliveries of urgent messages.
    ///
    /// The urgent flags come from the store. The two batch rules read the
    /// model (`self.model.open`), not the product: they check that the model
    /// stays sound. The product check of the batches is in `urgent_claim`
    /// (the items of each steer batch are exactly the claimable deliveries
    /// of the model, and no open batch holds one of them) and in the turn
    /// claims of the M2 runner.
    async fn check_m4(&mut self) {
        let urgent: Vec<Seq> = sqlx::query_scalar(
            "SELECT seq FROM messages WHERE room_id = ? AND urgent = 1 ORDER BY seq",
        )
        .bind(&self.room.0)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        let expected: Vec<Seq> = (1..=self.model.len())
            .filter(|seq| self.model.msg(*seq).urgent)
            .collect();
        assert_eq!(urgent, expected, "{}: the urgent messages", self.step);
        for agent in 0..self.n() {
            let mut items = BTreeSet::new();
            for open in &self.model.open[agent] {
                for seq in &open.items {
                    assert!(
                        !self.model.msg(*seq).urgent || items.insert(*seq),
                        "{}: message {seq} is in two open batches of {}",
                        self.step,
                        self.names[agent]
                    );
                    assert!(
                        !open.urgent || self.model.msg(*seq).urgent,
                        "{}: the steer batch {} of {} holds message {seq}, which is not urgent",
                        self.step,
                        open.id,
                        self.names[agent]
                    );
                }
            }
        }
    }

    /// A refused command: the error, then no change.
    async fn refused<T: std::fmt::Debug>(&mut self, answer: Result<T, HubError>, expected: &str) {
        match answer {
            Err(error) => assert_eq!(
                error_name(&error),
                expected,
                "{}: the error {error:?}",
                self.step
            ),
            Ok(value) => panic!(
                "{}: the hub accepted the command ({value:?}); the model expects {expected}",
                self.step
            ),
        }
        self.check(&[]).await;
    }

    fn accepted<T>(&self, answer: Result<T, HubError>) -> T {
        answer.unwrap_or_else(|error| {
            panic!(
                "{}: the hub refused a command that the model accepts: {error:?}",
                self.step
            )
        })
    }

    // ----- Operations -----

    async fn run(&mut self, index: usize, op: &Op2) {
        self.step = format!("op {index} ({op:?})");
        if self.deleted {
            self.step.push_str(": after the delete");
            self.after_delete(op).await;
            return;
        }
        match op {
            Op2::Send {
                from,
                to,
                fyi,
                reply_to,
                repeat,
            } => {
                let from = from.map_or(Who::Human, |agent| Who::Agent(agent % self.n()));
                self.send(from, to, *fyi, *reply_to, *repeat).await;
            }
            Op2::Claim { agent, start } => self.claim(agent % self.n(), *start).await,
            Op2::Turn {
                agent,
                to,
                outcome,
                decide,
            } => {
                let agent = agent % self.n();
                let before = self.model.open[agent].len();
                self.claim(agent, true).await;
                if self.model.open[agent].len() > before {
                    let input = self.model.open[agent].back().unwrap().id.clone();
                    // The moderator decides an item of its batch in the
                    // turn: its row is `in_turn` at the decision.
                    let items: Vec<Seq> = self
                        .model
                        .deliveries
                        .iter()
                        .filter(|((_, recipient), del)| {
                            *recipient == agent
                                && del.needs_routing
                                && del.input.as_deref() == Some(input.as_str())
                        })
                        .map(|((seq, _), _)| *seq)
                        .collect();
                    if let Some((pick, route)) = decide
                        && !items.is_empty()
                    {
                        let seq = items[usize::from(*pick) % items.len()];
                        self.step.push_str(": the decision");
                        self.decide_seq(Caller::Agent(agent), seq, route.as_deref(), false)
                            .await;
                    }
                    if !to.is_empty() {
                        self.step.push_str(": the send");
                        self.send(Who::Agent(agent), to, false, None, false).await;
                    }
                    self.step.push_str(": the finish");
                    self.finish(agent, vec![input], *outcome).await;
                }
            }
            Op2::Finish {
                agent,
                outcome,
                picks,
            } => {
                let agent = agent % self.n();
                let open: Vec<String> = self.model.open[agent]
                    .iter()
                    .map(|open| open.id.clone())
                    .collect();
                let inputs: Vec<String> = if open.is_empty() {
                    vec![self.new_input()]
                } else {
                    let mut inputs: Vec<String> = Vec::new();
                    for pick in picks {
                        let input = open[usize::from(*pick) % open.len()].clone();
                        if !inputs.contains(&input) {
                            inputs.push(input);
                        }
                    }
                    inputs
                };
                self.finish(agent, inputs, *outcome).await;
            }
            Op2::Decide {
                by,
                pick,
                undecided,
                route,
                note,
            } => {
                let by = self.caller(*by);
                self.decide(by, *pick, *undecided, route.as_deref(), *note)
                    .await;
            }
            Op2::Continue { pick, capped } => self.continue_message(*pick, *capped).await,
            Op2::ProposeClose { by } => match self.caller(*by) {
                Caller::Agent(agent) => self.propose_close(agent).await,
                Caller::Human | Caller::Moderator => unreachable!("an agent proposes"),
            },
            Op2::AnswerClose { accept } => self.answer_close(*accept).await,
            Op2::Room(action) => self.room_action(*action).await,
            Op2::Remove { agent } => self.remove(agent % self.n()).await,
            Op2::Settings(pick) => self.update_settings(settings_of(*pick)).await,
            Op2::Advance(step) => {
                let by = STEPS[usize::from(*step) % STEPS.len()];
                self.advance(by).await;
            }
            Op2::Crash => self.crash().await,
            Op2::Split(split) => self.split(split).await,
            Op2::Ask { agent, key } => {
                if let Some(agent) = self.running(*agent) {
                    self.ask(agent, *key).await;
                }
            }
            Op2::AskTurn {
                agent,
                answers,
                end,
            } => self.ask_turn(agent % self.n(), answers, *end).await,
            Op2::Answer { pick, answer } => self.answer(*pick, *answer).await,
            Op2::CloseRequest { pick } => self.close_request(*pick).await,
            Op2::Revoke { pick } => self.revoke(*pick).await,
            Op2::StopTurn { agent } => {
                if let Some(agent) = self.running(*agent) {
                    self.stop_turn(agent).await;
                }
            }
            Op2::Compact {
                agent,
                lag,
                crash,
                fail,
            } => {
                self.compact(agent % self.n(), *lag, *crash, *fail).await;
            }
            Op2::Edit { agent, change } => self.edit(agent % self.n(), *change).await,
            Op2::Handoff {
                agent,
                steps,
                crash,
            } => self.handoff(agent % self.n(), *steps, *crash).await,
            Op2::Resume { agent, lost } => self.resume(agent % self.n(), *lost).await,
            Op2::StartFresh { agent, crash } => self.start_fresh(agent % self.n(), *crash).await,
            Op2::Adopt { pick, known } => self.adopt(*pick, *known).await,
            Op2::Urgent {
                from,
                to,
                fyi,
                reply_to,
            } => {
                let from = from.map_or(Who::Human, |agent| Who::Agent(agent % self.n()));
                self.post_draft(from, to, *fyi, *reply_to, false, true)
                    .await;
            }
            Op2::UrgentClaim { agent } => match self.running(*agent) {
                Some(agent) => self.urgent_claim(agent).await,
                None => self.check(&[]).await,
            },
            Op2::SteerEnd { agent, end } => self.steer_end(agent % self.n(), *end).await,
            Op2::SteerTurn {
                agent,
                normal,
                end,
                then,
            } => {
                self.steer_turn(agent % self.n(), *normal, *end, *then)
                    .await;
            }
            Op2::Delete { close } => self.delete(*close).await,
        }
    }

    /// `Op2::Split`: the flag of the command makes its second write fail,
    /// the command runs with that failure in the model, then the hub
    /// crashes. The database then holds the first write without the second,
    /// as a crash between the two commits does (issue #262). It is not an
    /// exact copy: the best-effort writes of the hub after the failed write
    /// stay. The hub logs a failed `close_decided` and a failed escalation,
    /// and keeps the committed first write; the close proposal answers the
    /// store error after its message. The flag stays set until the hub task
    /// stops, so that no retry of the hub makes the second write before the
    /// crash.
    async fn split(&mut self, split: &Split) {
        self.set_split_flag(Some(split.flag())).await;
        self.split = true;
        let moderator = self.model.moderator.unwrap_or(0);
        match split {
            Split::Decide { pick, route } => {
                self.decide(Caller::Human, *pick, true, route.as_deref(), false)
                    .await;
            }
            Split::Reply { pick, to } => {
                let undecided: Vec<Seq> = (1..=self.model.len())
                    .filter(|seq| self.model.is_undecided(*seq))
                    .collect();
                // `send` names `reply_to = pick % len + 1`.
                let reply = undecided
                    .get(usize::from(*pick) % undecided.len().max(1))
                    .and_then(|seq| u8::try_from(seq - 1).ok());
                if reply.is_some() {
                    self.send(Who::Human, to, false, reply, false).await;
                }
            }
            Split::RemoveModerator => self.remove(moderator).await,
            Split::ProposeClose => self.propose_close(moderator).await,
        }
        self.split = false;
        self.step.push_str(": the crash");
        self.h.abort().await;
        self.set_split_flag(None).await;
        let report = self.h.restart(None).await;
        self.recovered(report).await;
    }

    /// Sets the one flag of `SPLIT_TRIGGERS`, or clears it.
    async fn set_split_flag(&mut self, flag: Option<&str>) {
        sqlx::query("DELETE FROM test_split")
            .execute(&mut self.raw)
            .await
            .unwrap();
        if let Some(flag) = flag {
            sqlx::query("INSERT INTO test_split (name) VALUES (?)")
                .bind(flag)
                .execute(&mut self.raw)
                .await
                .unwrap();
        }
    }

    /// The caller of an operation: `Moderator` becomes the agent with
    /// `is_moderator`, and each agent index is taken modulo the count of
    /// agents.
    fn caller(&self, by: Caller) -> Caller {
        match by {
            Caller::Human => Caller::Human,
            Caller::Moderator => Caller::Agent(self.model.moderator.unwrap_or(0)),
            Caller::Agent(agent) => Caller::Agent(agent % self.n()),
        }
    }

    async fn advance(&mut self, by: UnixMillis) {
        self.clock.advance(by);
        self.model.now += by;
        self.check(&[]).await;
    }

    /// The `to` of a valid draft (`resolve_names`), or the error.
    fn resolve(&self, from: Who, names: &[To]) -> Result<Vec<Who>, String> {
        let mut to: Vec<Who> = Vec::new();
        let mut add = |who: Who| {
            if who != from && !to.contains(&who) {
                to.push(who);
            }
        };
        for name in names {
            match *name {
                To::All => {
                    if let Who::Agent(agent) = from
                        && self.model.active_moderator() != Some(agent)
                    {
                        return Err("AllNotAllowed".to_owned());
                    }
                    for agent in self.model.active_agents() {
                        add(Who::Agent(agent));
                    }
                }
                To::Human => add(Who::Human),
                To::Agent(index) => {
                    let agent = index % self.n();
                    if self.model.removed[agent] {
                        return Err("UnknownMember".to_owned());
                    }
                    add(Who::Agent(agent));
                }
            }
        }
        Ok(to)
    }

    async fn send(&mut self, from: Who, to: &[To], fyi: bool, reply_to: Option<u8>, repeat: bool) {
        self.post_draft(from, to, fyi, reply_to, repeat, false)
            .await;
    }

    /// A send, or with `urgent` an urgent post (#331; `docs/design-m4.md`,
    /// section 7.4).
    async fn post_draft(
        &mut self,
        from: Who,
        to: &[To],
        fyi: bool,
        reply_to: Option<u8>,
        repeat: bool,
        urgent: bool,
    ) {
        let last = self.last_sent.get(&from).filter(|_| repeat).cloned();
        let (names, body) = match last {
            Some(last) => last,
            None => (
                to.iter().map(|to| self.to_name(*to)).collect(),
                self.body("m"),
            ),
        };
        // The names as entries of `To`, for the model.
        let entries: Vec<To> = names
            .iter()
            .map(|name| {
                if name == ALL_MEMBERS {
                    To::All
                } else if name == HUMAN_MEMBER_NAME {
                    To::Human
                } else {
                    To::Agent(self.names.iter().position(|known| known == name).unwrap())
                }
            })
            .collect();
        let reply_to = reply_to
            .filter(|_| self.model.len() > 0)
            .map(|pick| Seq::from(pick) % self.model.len() + 1);
        let kind = if fyi {
            MessageKind::Fyi
        } else {
            MessageKind::Message
        };
        let draft = MessageDraft {
            to: names.clone(),
            body: body.clone(),
            kind: fyi.then_some(MessageKind::Fyi),
            reply_to,
            urgent,
        };
        let answer = self.h.hub.post(self.origin(from), draft).await;

        // The model, in the order of the hub (`post` in `actor.rs`).
        let err = |text: &str| Some(text.to_owned());
        let mut error: Option<String> = None;
        if let Who::Agent(agent) = from
            && self.model.removed[agent]
        {
            error = err("MemberNotFound");
        } else if self.model.state == RoomState::Closed {
            error = err("RoomClosed");
        }
        let resolved = match &error {
            Some(_) => Vec::new(),
            None => match self.resolve(from, &entries) {
                Ok(to) => to,
                Err(text) => {
                    error = Some(text);
                    Vec::new()
                }
            },
        };
        // #331 (`check_urgent`, after the M1 checks): the human only, a
        // running room, not `fyi`, and a recipient other than the sender,
        // in this order. The text of the refusal names the first rule that
        // fails, so the test compares the text too.
        let mut urgent_refusal: Option<&str> = None;
        if urgent && error.is_none() {
            urgent_refusal = if from != Who::Human {
                Some("only the human can send an urgent message")
            } else if self.model.state != RoomState::Running {
                Some("an urgent message needs a running room; resume the room first")
            } else if kind == MessageKind::Fyi {
                Some("an fyi message cannot be urgent; select another kind")
            } else if resolved.is_empty() {
                Some("an urgent message needs a recipient")
            } else {
                None
            };
            if urgent_refusal.is_some() {
                error = err("InvalidArguments");
            }
        }
        let to_set: BTreeSet<Who> = resolved.iter().copied().collect();
        if error.is_none() && self.model.settings.duplicate_window_secs > 0 {
            let window = UnixMillis::from(self.model.settings.duplicate_window_secs) * SECOND;
            let now = self.model.now;
            let duplicate = self.model.messages.iter().any(|message| {
                message.from == from
                    && message.body == body
                    && message.created_at >= now - window
                    && now.saturating_sub(message.created_at) < window
                    && message.to.iter().copied().collect::<BTreeSet<Who>>() == to_set
            });
            if duplicate {
                error = err("DuplicateSend");
            }
        }
        let moderator = self.model.active_moderator();
        let from_moderator = matches!(from, Who::Agent(agent) if moderator == Some(agent));
        let (mut routing, mut recipients) =
            if kind == MessageKind::Fyi || (resolved.is_empty() && from_moderator) {
                (RoutingState::StoredOnly, Vec::new())
            } else if !resolved.is_empty() {
                let agents: Vec<usize> = resolved
                    .iter()
                    .filter_map(|who| match who {
                        Who::Agent(agent) => Some(*agent),
                        Who::Human => None,
                    })
                    .collect();
                (RoutingState::Addressed, agents)
            } else if let Some(moderator) = moderator {
                (RoutingState::NeedsRouting, vec![moderator])
            } else {
                if from == Who::Human && error.is_none() {
                    error = err("NoRecipient");
                }
                (RoutingState::NeedsHuman, Vec::new())
            };
        if let Some(expected) = error {
            if let (Some(text), Err(HubError::InvalidArguments(got))) = (urgent_refusal, &answer) {
                assert_eq!(got, text, "{}: the refusal of the urgent post", self.step);
            }
            self.refused(answer, &expected).await;
            return;
        }
        let receipt = self.accepted(answer);

        let depth = self.model.depth_of(from);
        if !recipients.is_empty()
            && matches!(
                routing,
                RoutingState::Addressed | RoutingState::NeedsRouting
            )
            && depth > self.model.settings.depth_cap
        {
            routing = RoutingState::Capped;
            recipients.clear();
        }
        // The reply decision (`docs/design-m2.md`, section 5.3).
        let decides = from == Who::Human || from_moderator;
        let answered = reply_to.filter(|seq| decides && self.model.is_undecided(*seq));
        let seq = self.model.len() + 1;
        assert_eq!(receipt.seq, seq, "{}: the seq of the receipt", self.step);
        let delivered: Vec<String> = recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(
            receipt.delivered_to, delivered,
            "{}: delivered_to",
            self.step
        );
        assert_eq!(
            receipt.to_human,
            resolved.contains(&Who::Human),
            "{}: to_human",
            self.step
        );

        let created_at = self.created_at(seq).await;
        self.model.messages.push(Msg2 {
            from,
            to: resolved,
            kind,
            body: body.clone(),
            reply_to,
            depth,
            routing,
            created_at,
            decision: None,
            urgent,
        });
        for agent in &recipients {
            self.model.deliveries.insert(
                (seq, *agent),
                Del2::new(routing == RoutingState::NeedsRouting),
            );
        }
        if let Some(answered) = answered {
            let message = self.model.msg_mut(answered);
            message.routing = RoutingState::Answered;
            message.decision = Some((from, DecisionAction::Reply.as_str()));
            self.model.deadlines.remove(&answered);
            if let Some(moderator) = moderator
                && !self.split
            {
                self.model.close_decided(moderator);
            }
        }
        if routing == RoutingState::NeedsRouting {
            let at = self.model.now + self.model.timeout();
            self.model.deadlines.insert(seq, at);
        }
        self.last_sent.insert(from, (names, body));
        if urgent {
            self.urgents.clone_from(&recipients);
        }
        self.check(&recipients).await;
    }

    /// The `created_at` of a message row: the store stamps it with the
    /// manual clock of the hub (issue #262).
    async fn created_at(&mut self, seq: Seq) -> UnixMillis {
        let at: UnixMillis =
            sqlx::query_scalar("SELECT created_at FROM messages WHERE room_id = ? AND seq = ?")
                .bind(&self.room.0)
                .bind(seq)
                .fetch_one(&mut self.raw)
                .await
                .unwrap();
        assert_eq!(
            at, self.model.now,
            "{}: created_at of message {seq} is the time of the manual clock",
            self.step
        );
        at
    }

    async fn claim(&mut self, agent: usize, start: bool) {
        let input = self.new_input();
        // #286: the revisions and `seen` before the claim, for the parts of
        // the batch.
        let revs = self.revs(agent).await;
        let answer = self
            .h
            .hub
            .claim_deliveries(self.agents[agent].clone(), InputId::from(input.as_str()))
            .await;
        let answer = self.accepted(answer);
        // The model: `close_decided` of the moderator, then the gate.
        let model = &mut self.model;
        model.armed[agent] = false;
        model.timer[agent] = None;
        if !model.removed[agent] && model.moderator == Some(agent) {
            model.close_decided(agent);
        }
        let gate = model.gate(agent);
        let held = |reason, until| Hold { reason, until };
        let expected = match gate {
            // The gate of the hub opens for a member with nothing pending
            // and in a closed room, so the member leaves `slot_waiters`. A
            // removed member does not reach the gate.
            Gate::Nothing => {
                if !model.removed[agent] {
                    model.waiters.retain(|waiter| *waiter != agent);
                }
                None
            }
            Gate::Paused => Some(held(HoldReason::RoomPaused, None)),
            Gate::PauseRoom => {
                model.state = RoomState::Paused;
                model.pause_reason = Some(PauseReason::TurnBudget);
                Some(held(HoldReason::RoomPaused, None))
            }
            Gate::Busy => {
                if !model.waiters.contains(&agent) {
                    model.waiters.push_back(agent);
                }
                Some(held(HoldReason::RoomBusy, None))
            }
            Gate::TurnLimit(until) => {
                model.timer[agent] = Some(until);
                Some(held(HoldReason::TurnLimit, Some(until)))
            }
            Gate::Open => {
                model.waiters.retain(|waiter| *waiter != agent);
                None
            }
        };
        match (&answer, gate) {
            (Claim::Batch(batch), Gate::Open) => {
                self.take_batch(agent, &input, batch, start, revs).await;
            }
            (Claim::Nothing, Gate::Nothing) => {}
            (Claim::Held(hold), _) if Some(*hold) == expected => {}
            _ => panic!(
                "{}: the claim of {} answered {answer:?}; the model expects the gate {gate:?}",
                self.step, self.names[agent]
            ),
        }
        self.check(&[]).await;
    }

    /// A batch: each `pending` delivery of the agent, also the re-flagged
    /// ones, in `seq` order, with the routing labels of section 7.2.
    async fn take_batch(
        &mut self,
        agent: usize,
        input: &str,
        batch: &TurnBatch,
        start: bool,
        revs: Revs,
    ) {
        let claimed: Vec<Seq> = self
            .model
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::Pending
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
        assert_eq!(
            seqs, claimed,
            "{}: the batch of {}",
            self.step, self.names[agent]
        );
        let mut needs_routing = 0;
        for item in &batch.items {
            let del = &self.model.deliveries[&(item.seq, agent)];
            let message = self.model.msg(item.seq);
            // M5 (`docs/design-m5.md`, section 11.3): a gate item names the
            // members of the message, its depth and the cut of its body.
            let mut body = message.body.as_str();
            let label = if del.needs_routing {
                needs_routing += 1;
                let cut = (body.len() > GATE_PREVIEW_BYTES).then(|| Cut {
                    shown: body.floor_char_boundary(GATE_PREVIEW_BYTES),
                    total: body.len(),
                });
                if let Some(cut) = cut {
                    body = &body[..cut.shown];
                }
                ItemRouting::Waits {
                    again: del.reflagged,
                    to: message
                        .to
                        .iter()
                        .map(|who| Addressee {
                            name: self.name(*who),
                            kind: match who {
                                Who::Human => MemberKind::Human,
                                Who::Agent(_) => MemberKind::Agent,
                            },
                            you: *who == Who::Agent(agent),
                            removed: matches!(who, Who::Agent(named) if self.model.removed[*named]),
                        })
                        .collect(),
                    depth: message.depth,
                    cut,
                }
            } else if let Some(by) = del.routed_by {
                ItemRouting::RoutedBy {
                    name: self.name(by),
                    note: del.route_note.clone(),
                }
            } else {
                ItemRouting::Plain
            };
            assert_eq!(
                item.routing, label,
                "{}: the label of item {}",
                self.step, item.seq
            );
            assert_eq!(
                item.body, body,
                "{}: the body of item {}",
                self.step, item.seq
            );
            assert_eq!(
                item.from_name,
                self.name(message.from),
                "{}: from_name",
                self.step
            );
        }
        assert_eq!(
            batch.needs_routing, needs_routing,
            "{}: needs_routing of the batch",
            self.step
        );
        // #286 (design-m2 7.1, design-m3 8.5 and 11.4): a batch carries each
        // part whose revision is newer than `seen`. After a `ResetSeen` the
        // parts come again: a repeat, never a loss.
        let carried = [
            (
                batch.roster.is_some(),
                revs.current[0],
                revs.seen[0],
                "roster",
            ),
            (
                batch.brief.is_some(),
                revs.current[1],
                revs.seen[1],
                "brief",
            ),
            (batch.you.is_some(), revs.current[2], revs.seen[2], "[you]"),
        ]
        .map(|(has, current, seen, part)| {
            assert_eq!(
                has,
                current > seen,
                "{}: the batch of {} and the part {part} (revision {current}, seen {seen})",
                self.step,
                self.names[agent]
            );
            has.then_some(current)
        });
        for seq in &claimed {
            let del = self.model.deliveries.get_mut(&(*seq, agent)).unwrap();
            del.state = DeliveryState::InTurn;
            del.input = Some(input.to_owned());
        }
        // #286: an adopted agent with no session row yet runs no turn row.
        let turn = if let (true, Some(session)) = (start, self.sessions[agent].clone()) {
            let id = format!("turn-{input}");
            let supervisor = self.h.store().supervisor();
            supervisor
                .begin_turn(&NewTurn {
                    id: TurnId::from(id.as_str()),
                    member: self.agents[agent].clone(),
                    session,
                    trigger: TurnTrigger::Delivery,
                    input: String::new(),
                })
                .await
                .unwrap();
            let started_at: UnixMillis =
                sqlx::query_scalar("SELECT started_at FROM turns WHERE id = ?")
                    .bind(&id)
                    .fetch_one(&mut self.raw)
                    .await
                    .unwrap();
            assert_eq!(
                started_at, self.model.now,
                "{}: started_at of {id} is the time of the manual clock",
                self.step
            );
            self.model.turns.push(Turn2 {
                id: id.clone(),
                member: agent,
                started_at,
                counted: true,
            });
            Some(id)
        } else {
            None
        };
        self.model.open[agent].push_back(Open2 {
            id: input.to_owned(),
            turn,
            carried,
            urgent: false,
            items: claimed,
        });
    }

    async fn finish(&mut self, agent: usize, inputs: Vec<String>, outcome: Outcome) {
        // The turn of the first input, as the supervisor names the turn of
        // a steered input.
        let turn = self.model.open[agent]
            .iter()
            .find(|open| open.id == inputs[0])
            .and_then(|open| open.turn.clone());
        let carried: Vec<[Option<u32>; 3]> = self.model.open[agent]
            .iter()
            .filter(|open| inputs.contains(&open.id))
            .map(|open| open.carried)
            .collect();
        let answer = self
            .h
            .hub
            .finish_inputs(
                self.agents[agent].clone(),
                inputs
                    .iter()
                    .map(|input| InputId::from(input.as_str()))
                    .collect(),
                turn.as_deref().map(TurnId::from),
                outcome.input_outcome(),
            )
            .await;
        self.accepted(answer);
        // #286: `finish_revs` raises `seen` to each part that a done turn
        // carried (design-m3 8.5).
        if outcome == Outcome::Done && !self.model.removed[agent] {
            let seen = self.revs(agent).await.seen;
            for parts in &carried {
                for (part, rev) in parts.iter().enumerate() {
                    if let Some(rev) = rev {
                        assert!(
                            seen[part] >= *rev,
                            "{}: seen {seen:?} of {} after a done turn that carried part {part} at revision {rev}",
                            self.step,
                            self.names[agent]
                        );
                    }
                }
            }
        }

        let model = &mut self.model;
        let named: Vec<Seq> = model
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent
                    && del.state == DeliveryState::InTurn
                    && del
                        .input
                        .as_ref()
                        .is_some_and(|input| inputs.contains(input))
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        let got = matches!(outcome, Outcome::Done | Outcome::CountedRetry);
        if got && let Some(depth) = named.iter().map(|seq| model.msg(*seq).depth).max() {
            model.last_turn_depth[agent] = Some(depth);
        }
        let removed = model.removed[agent];
        let mut reflag = Vec::new();
        for seq in &named {
            let decided = model.msg(*seq).decision.is_some();
            let del = model.deliveries.get_mut(&(*seq, agent)).unwrap();
            // A retry closes a `needs_routing` row of a decided message: it
            // goes neither back to `pending` nor to `failed` (section 5.4,
            // review of PR #261).
            if outcome != Outcome::Done && del.needs_routing && decided {
                del.state = DeliveryState::Done;
                del.input = None;
                continue;
            }
            if removed && outcome != Outcome::Done {
                del.state = DeliveryState::Failed;
                del.input = None;
                continue;
            }
            match outcome {
                Outcome::Done => {
                    del.state = DeliveryState::Done;
                    del.turn.clone_from(&turn);
                    if del.needs_routing && !del.reflagged {
                        reflag.push(*seq);
                    }
                }
                Outcome::CountedRetry => {
                    del.attempts += 1;
                    del.input = None;
                    del.state = if del.attempts >= ATTEMPTS_TO_FAIL {
                        DeliveryState::Failed
                    } else {
                        DeliveryState::Pending
                    };
                }
                Outcome::UncountedRetry => {
                    del.state = DeliveryState::Pending;
                    del.input = None;
                }
            }
        }
        if outcome == Outcome::UncountedRetry
            && let Some(turn) = &turn
        {
            for row in model
                .turns
                .iter_mut()
                .filter(|row| row.id == *turn && row.member == agent)
            {
                row.counted = false;
            }
        }
        if turn.is_some() && got && !named.is_empty() {
            model.turns_used += 1;
        }
        // The re-flag (PRD 7.3): at `Done` of the moderator, each
        // `needs_routing` delivery of the inputs whose message is undecided
        // goes back to `pending` one time.
        if outcome == Outcome::Done && model.moderator == Some(agent) && !removed {
            for seq in reflag {
                if matches!(
                    model.msg(seq).routing,
                    RoutingState::NeedsRouting | RoutingState::NeedsHuman
                ) {
                    let del = model.deliveries.get_mut(&(seq, agent)).unwrap();
                    del.state = DeliveryState::Pending;
                    del.reflagged = true;
                    del.input = None;
                    del.turn = None;
                }
            }
        }
        let mut wakes = Vec::new();
        if outcome != Outcome::Done && model.pending_count(agent) > 0 {
            wakes.push(agent);
        }
        if !named.is_empty() {
            wakes.extend(model.waiters.drain(..));
        }
        let had_open = !model.open[agent].is_empty();
        model.open[agent].retain(|open| !inputs.contains(&open.id));
        // The supervisor claims after each turn.
        if had_open && model.open[agent].is_empty() {
            model.armed[agent] = true;
        }
        // #286: the end of the turn closes its open requests (section 7.3).
        if self.model.open[agent].is_empty() {
            self.close_requests(agent, None).await;
        }
        self.check(&wakes).await;
    }

    /// The undecided, capped or other message that an operation names.
    fn pick_seq(&self, pick: u8, prefer: impl Fn(&Msg2) -> bool, preferred: bool) -> Option<Seq> {
        let len = self.model.len();
        if len == 0 {
            return None;
        }
        let matching: Vec<Seq> = (1..=len)
            .filter(|seq| prefer(self.model.msg(*seq)))
            .collect();
        if preferred && !matching.is_empty() {
            return Some(matching[usize::from(pick) % matching.len()]);
        }
        // Sometimes a seq after the last message.
        Some(Seq::from(pick) % (len + 1) + 1)
    }

    async fn decide(
        &mut self,
        by: Caller,
        pick: u8,
        undecided: bool,
        route: Option<&[To]>,
        note: bool,
    ) {
        let Some(seq) = self.pick_seq(
            pick,
            |message| {
                message.decision.is_none()
                    && matches!(
                        message.routing,
                        RoutingState::NeedsRouting | RoutingState::NeedsHuman
                    )
            },
            undecided,
        ) else {
            return;
        };
        self.decide_seq(by, seq, route, note).await;
    }

    async fn decide_seq(&mut self, by: Caller, seq: Seq, route: Option<&[To]>, note: bool) {
        let note = note.then(|| self.body("note-"));
        let decision = match route {
            Some(names) => DecisionDraft::Redirect {
                to: names.iter().map(|to| self.to_name(*to)).collect(),
                reason: note.clone(),
            },
            None => DecisionDraft::Refuse {
                reason: Some("no one needs it".to_owned()),
            },
        };
        // `Self::caller` resolved `Moderator`.
        let caller = match by {
            Caller::Human | Caller::Moderator => Who::Human,
            Caller::Agent(agent) => Who::Agent(agent),
        };
        let origin = self.origin(caller);
        let answer = self
            .h
            .hub
            .decide(origin, self.room.clone(), seq, decision)
            .await;

        // The checks of `decide`, in their order (`docs/design-m2.md`,
        // section 5.4, "Errors of Decide").
        let model = &self.model;
        let error = if matches!(by, Caller::Agent(agent) if model.removed[agent]) {
            Some("MemberNotFound".to_owned())
        } else if model.state == RoomState::Closed {
            Some("InvalidRoomState(closed)".to_owned())
        } else if matches!(by, Caller::Agent(agent) if model.moderator != Some(agent)) {
            Some("NotModerator".to_owned())
        } else if seq > model.len() {
            Some(format!("UnknownSeq({seq})"))
        } else if model.msg(seq).decision.is_some() {
            Some(format!("AlreadyDecided({seq})"))
        } else if !model.is_undecided(seq) {
            Some(format!("NotUndecided({seq}, {})", model.msg(seq).routing))
        } else {
            None
        };
        if let Some(expected) = error {
            self.refused(answer, &expected).await;
            return;
        }
        let from = self.model.msg(seq).from;
        let targets: Result<Vec<Who>, &str> = match route {
            None => Ok(Vec::new()),
            Some(names) => {
                let mut targets: Vec<Who> = Vec::new();
                let mut unknown = false;
                for name in names {
                    let mut add = |who: Who| {
                        if who != from && who != caller && !targets.contains(&who) {
                            targets.push(who);
                        }
                    };
                    match *name {
                        To::All => {
                            for agent in self.model.active_agents() {
                                add(Who::Agent(agent));
                            }
                        }
                        To::Human => add(Who::Human),
                        To::Agent(index) => {
                            let agent = index % self.n();
                            if self.model.removed[agent] {
                                unknown = true;
                                break;
                            }
                            add(Who::Agent(agent));
                        }
                    }
                }
                if unknown {
                    Err("UnknownMember")
                } else if targets.is_empty() {
                    Err("NoRouteTarget")
                } else {
                    Ok(targets)
                }
            }
        };
        let targets = match targets {
            Ok(targets) => targets,
            Err(expected) => {
                self.refused(answer, expected).await;
                return;
            }
        };
        let receipt = self.accepted(answer);
        let recipients: Vec<usize> = targets
            .iter()
            .filter_map(|who| match who {
                Who::Agent(agent) => Some(*agent),
                Who::Human => None,
            })
            .collect();
        assert_eq!(receipt.seq, seq, "{}: the seq of the receipt", self.step);
        let delivered: Vec<String> = recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(
            receipt.delivered_to, delivered,
            "{}: delivered_to",
            self.step
        );
        assert_eq!(
            receipt.to_human,
            targets.contains(&Who::Human),
            "{}: to_human",
            self.step
        );

        let model = &mut self.model;
        let in_turn_before = model
            .deliveries
            .range((seq, 0)..(seq + 1, 0))
            .any(|(_, del)| del.state == DeliveryState::InTurn);
        let (state, action) = if route.is_some() {
            (RoutingState::Routed, DecisionAction::Route)
        } else {
            (RoutingState::Dismissed, DecisionAction::Dismiss)
        };
        let message = model.msg_mut(seq);
        message.routing = state;
        message.decision = Some((caller, action.as_str()));
        for agent in &recipients {
            model.deliveries.insert(
                (seq, *agent),
                Del2 {
                    routed_by: Some(caller),
                    route_note: note.clone(),
                    ..Del2::new(false)
                },
            );
        }
        model.deadlines.remove(&seq);
        if let Some(moderator) = model.active_moderator()
            && !self.split
        {
            model.close_decided(moderator);
        }
        let mut wakes = recipients.clone();
        // A route can turn the `in_turn` row of the moderator into a routed
        // `pending` row, which frees its turn slot. A dismiss changes no
        // delivery.
        if !recipients.is_empty() && in_turn_before {
            wakes.extend(model.waiters.drain(..));
        }
        self.check(&wakes).await;
    }

    async fn continue_message(&mut self, pick: u8, capped: bool) {
        let Some(seq) = self.pick_seq(
            pick,
            |message| message.routing == RoutingState::Capped,
            capped,
        ) else {
            return;
        };
        let answer = self.h.hub.continue_message(self.room.clone(), seq).await;
        let model = &self.model;
        let error = if model.state == RoomState::Closed {
            Some("InvalidRoomState(closed)".to_owned())
        } else if seq > model.len() {
            Some(format!("UnknownSeq({seq})"))
        } else if model.msg(seq).routing != RoutingState::Capped {
            Some("InvalidArguments".to_owned())
        } else {
            None
        };
        if let Some(expected) = error {
            self.refused(answer, &expected).await;
            return;
        }
        let receipt = self.accepted(answer);
        // `route_again`: rules 2 to 5 with the roster of now.
        let message = model.msg(seq).clone();
        let moderator = model.active_moderator();
        let addressees: Vec<Who> = message
            .to
            .iter()
            .copied()
            .filter(|who| {
                *who != message.from && !matches!(who, Who::Agent(agent) if model.removed[*agent])
            })
            .collect();
        let from_moderator = matches!(message.from, Who::Agent(agent) if moderator == Some(agent));
        let (mut routing, mut recipients) =
            if message.kind == MessageKind::Fyi || (addressees.is_empty() && from_moderator) {
                (RoutingState::StoredOnly, Vec::new())
            } else if !addressees.is_empty() {
                let agents: Vec<usize> = addressees
                    .iter()
                    .filter_map(|who| match who {
                        Who::Agent(agent) => Some(*agent),
                        Who::Human => None,
                    })
                    .collect();
                (RoutingState::Addressed, agents)
            } else if let Some(moderator) = moderator {
                (RoutingState::NeedsRouting, vec![moderator])
            } else {
                (RoutingState::NeedsHuman, Vec::new())
            };
        if routing != RoutingState::Addressed && !message.to.is_empty() {
            routing = RoutingState::Addressed;
            recipients.clear();
        }
        assert_eq!(receipt.seq, seq, "{}: the seq of the receipt", self.step);
        let delivered: Vec<String> = recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(
            receipt.delivered_to, delivered,
            "{}: delivered_to",
            self.step
        );

        let model = &mut self.model;
        let row = model.msg_mut(seq);
        row.depth = 0;
        row.routing = routing;
        for agent in &recipients {
            model.deliveries.insert(
                (seq, *agent),
                Del2::new(routing == RoutingState::NeedsRouting),
            );
        }
        model.event(Ev::Continued(seq));
        if routing == RoutingState::NeedsRouting {
            let at = model.now + model.timeout();
            model.deadlines.insert(seq, at);
        }
        self.check(&recipients).await;
    }

    async fn propose_close(&mut self, agent: usize) {
        let body = self.body("summary-");
        let answer = self
            .h
            .hub
            .propose_close(self.agents[agent].clone(), body.clone())
            .await;
        let model = &self.model;
        let error = if model.removed[agent] {
            Some("MemberNotFound".to_owned())
        } else if model.active_moderator() != Some(agent) {
            Some("NotModerator".to_owned())
        } else if model.state == RoomState::Closed {
            Some("InvalidRoomState(closed)".to_owned())
        } else {
            model
                .close_proposal
                .map(|seq| format!("CloseProposalOpen({seq})"))
        };
        if let Some(expected) = error {
            self.refused(answer, &expected).await;
            return;
        }
        let seq = self.model.len() + 1;
        if self.split {
            // The message is committed, the proposal is not, and the hub
            // answers the store error.
            assert!(
                matches!(answer, Err(HubError::Store(_))),
                "{}: the proposal with a failed second write answered {answer:?}",
                self.step
            );
        } else {
            let receipt = self.accepted(answer);
            assert_eq!(receipt.seq, seq, "{}: the seq of the proposal", self.step);
        }
        let depth = self.model.depth_of(Who::Agent(agent));
        let created_at = self.created_at(seq).await;
        self.model.messages.push(Msg2 {
            from: Who::Agent(agent),
            to: vec![Who::Human],
            kind: MessageKind::Result,
            body,
            reply_to: None,
            depth,
            routing: RoutingState::Addressed,
            created_at,
            decision: None,
            urgent: false,
        });
        if !self.split {
            self.model.close_proposal = Some(seq);
        }
        self.check(&[]).await;
    }

    async fn answer_close(&mut self, accept: bool) {
        let answer = self.h.hub.answer_close(self.room.clone(), accept).await;
        if self.model.close_proposal.is_none() {
            self.refused(answer, "InvalidArguments").await;
            return;
        }
        self.accepted(answer);
        if accept {
            self.close_room();
        } else {
            self.model.close_proposal = None;
        }
        self.check(&[]).await;
    }

    /// `Close` in the model: the proposal, the deadlines and the slot
    /// waiters go (`docs/design-m2.md`, section 5.6).
    fn close_room(&mut self) {
        let model = &mut self.model;
        model.close_proposal = None;
        model.state = RoomState::Closed;
        model.pause_reason = None;
        model.waiters.clear();
        model.deadlines.clear();
        model.event(Ev::Closed);
    }

    async fn room_action(&mut self, action: RoomAction) {
        let answer = self.h.hub.set_room_state(self.room.clone(), action).await;
        let model = &self.model;
        let from_ok = match action {
            RoomAction::Pause => model.state == RoomState::Running,
            RoomAction::Resume => model.state == RoomState::Paused,
            RoomAction::Close => model.state != RoomState::Closed,
            RoomAction::Reopen => model.state == RoomState::Closed,
        };
        if !from_ok {
            let expected = format!("InvalidRoomState({})", model.state);
            self.refused(answer, &expected).await;
            return;
        }
        if action == RoomAction::Resume
            && let Some(budget) = model.settings.turn_budget
            && model.turns_used >= budget
        {
            self.refused(answer, &format!("TurnBudgetReached({budget})"))
                .await;
            return;
        }
        self.accepted(answer);
        let mut wakes = Vec::new();
        match action {
            RoomAction::Pause => {
                self.model.state = RoomState::Paused;
                self.model.pause_reason = Some(PauseReason::Human);
            }
            RoomAction::Resume => {
                self.model.state = RoomState::Running;
                self.model.pause_reason = None;
                wakes = self.model.active_agents();
            }
            RoomAction::Close => self.close_room(),
            RoomAction::Reopen => {
                let model = &mut self.model;
                model.state = RoomState::Running;
                model.event(Ev::Reopened);
                for agent in model.active_agents() {
                    model.agent_state[agent] = "starting".to_owned();
                    // `member_added`: the actor starts and claims.
                    model.armed[agent] = true;
                }
                model.rearm();
            }
        }
        self.check(&wakes).await;
    }

    async fn remove(&mut self, agent: usize) {
        let answer = self.h.hub.remove_member(self.agents[agent].clone()).await;
        if self.model.removed[agent] {
            self.refused(answer, "MemberNotFound").await;
            return;
        }
        self.accepted(answer);
        let split = self.split;
        let model = &mut self.model;
        model.removed[agent] = true;
        for ((seq, recipient), del) in &mut model.deliveries {
            if *recipient == agent && del.state == DeliveryState::Pending {
                let decided = model.messages[usize::try_from(*seq - 1).unwrap()]
                    .decision
                    .is_some();
                del.state = if del.needs_routing && decided {
                    DeliveryState::Done
                } else {
                    DeliveryState::Failed
                };
                del.input = None;
            }
        }
        model.last_turn_depth[agent] = None;
        model.waiters.retain(|waiter| *waiter != agent);
        model.armed[agent] = false;
        model.timer[agent] = None;
        // A removed moderator: each `needs_routing` message goes to the
        // human at once (`docs/design-m2.md`, section 5.4). In `Op2::Split`
        // each escalation fails, and the hub gives the message a deadline
        // that is due now. The timer thus tries again at once. The retry
        // fails too, because the flag stays set until the crash, and the next
        // deadline is `ESCALATION_RETRY_MILLIS` later, which the manual clock
        // does not reach. The restart then escalates at once.
        if model.moderator == Some(agent) {
            model.deadlines.clear();
            if model.state != RoomState::Closed && !split {
                for message in &mut model.messages {
                    if message.routing == RoutingState::NeedsRouting {
                        message.routing = RoutingState::NeedsHuman;
                    }
                }
            }
        }
        self.check(&[]).await;
    }

    async fn update_settings(&mut self, settings: RoomSettings) {
        let patch = RoomPatch {
            brief: None,
            settings: Some(settings),
        };
        let answer = self.h.hub.update_room(self.room.clone(), patch).await;
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        self.accepted(answer);
        let model = &mut self.model;
        let mut wakes = Vec::new();
        if settings != model.settings {
            let timeout_changed =
                settings.routing_timeout_secs != model.settings.routing_timeout_secs;
            model.settings = settings;
            wakes = model.active_agents();
            if timeout_changed {
                model.rearm();
            }
        }
        self.check(&wakes).await;
    }

    /// The hub crashes while it waits; the store opens again and `recover`
    /// runs (`docs/design-m2.md`, sections 4.2 and 5.10).
    async fn crash(&mut self) {
        let report = self.h.crash(None).await;
        self.recovered(report).await;
    }

    /// The model of `recover` and of the start of a new hub, after a crash.
    async fn recovered(&mut self, report: RecoveryReport) {
        let model = &mut self.model;
        let mut expected = RecoveryReport::default();
        // A `pending` `needs_routing` row of a decided message: a crash
        // between a decision and `close_decided` (`Op2::Split`). `recover`
        // closes it with no attempt, and the report does not count it
        // (issue #262).
        for ((seq, _), del) in &mut model.deliveries {
            let decided = model.messages[usize::try_from(*seq - 1).unwrap()]
                .decision
                .is_some();
            if del.state == DeliveryState::Pending && del.needs_routing && decided {
                del.state = DeliveryState::Done;
            }
        }
        for ((seq, recipient), del) in &mut model.deliveries {
            if del.state != DeliveryState::InTurn {
                continue;
            }
            del.input = None;
            let decided = model.messages[usize::try_from(*seq - 1).unwrap()]
                .decision
                .is_some();
            if del.needs_routing && decided {
                // Closed, with no attempt; the report does not count it.
                del.state = DeliveryState::Done;
            } else if model.removed[*recipient] {
                del.state = DeliveryState::Failed;
                expected.failed += 1;
            } else {
                del.attempts += 1;
                if del.attempts >= ATTEMPTS_TO_FAIL {
                    del.state = DeliveryState::Failed;
                    expected.failed += 1;
                } else {
                    del.state = DeliveryState::Pending;
                    expected.reset_to_pending += 1;
                }
            }
        }
        assert_eq!(report, expected, "{}: the report of recover", self.step);
        // Each active agent of a room that is not closed starts again, also
        // in a paused room (review of PR #255); an agent of a closed room is
        // stopped.
        let closed = model.state == RoomState::Closed;
        for agent in model.active_agents() {
            model.agent_state[agent] = if closed { "stopped" } else { "starting" }.to_owned();
            model.armed[agent] = !closed;
            model.timer[agent] = None;
        }
        for open in &mut model.open {
            open.clear();
        }
        model.last_turn_depth.fill(None);
        model.waiters.clear();
        if closed {
            model.deadlines.clear();
        } else {
            model.rearm();
        }
        // #286 (design-m3 4.2): the startup closes each open request row. No
        // process of the earlier core lives.
        let closed_rows = self
            .h
            .store()
            .supervisor()
            .close_all_open_approvals()
            .await
            .unwrap();
        let mut expected: Vec<String> = Vec::new();
        for row in &mut self.m3.approvals {
            if row.state == ApprovalState::Open {
                row.state = ApprovalState::Closed;
                expected.push(row.id.clone());
            }
        }
        let mut got: Vec<String> = closed_rows.iter().map(|row| row.id.to_string()).collect();
        got.sort();
        expected.sort();
        assert_eq!(
            got, expected,
            "{}: the rows that the startup closed",
            self.step
        );
        self.check(&[]).await;
    }

    /// The drain: the human decides each undecided message and lifts each
    /// limit, then the supervisor claims and finishes until no agent has a
    /// reason to claim. Each step goes through the checks.
    async fn drain(&mut self) {
        self.step = "drain: no limits".to_owned();
        if self.model.state == RoomState::Closed {
            self.room_action(RoomAction::Reopen).await;
        }
        let open = RoomSettings {
            turn_budget: None,
            turns_per_agent_per_hour: 600,
            concurrent_turns: 16,
            ..self.model.settings
        };
        self.update_settings(open).await;
        if self.model.state == RoomState::Paused {
            self.room_action(RoomAction::Resume).await;
        }
        let undecided: Vec<Seq> = (1..=self.model.len())
            .filter(|seq| self.model.is_undecided(*seq))
            .collect();
        for seq in undecided {
            self.step = format!("drain: dismiss {seq}");
            // `pick_seq` with `pick = seq - 1` and no preference names `seq`.
            let pick = u8::try_from(seq - 1).unwrap();
            self.decide(Caller::Human, pick, false, None, false).await;
        }
        for round in 0..8 {
            let mut progress = false;
            for agent in 0..self.n() {
                self.step = format!("drain round {round}: {}", self.names[agent]);
                let open: Vec<String> = self.model.open[agent]
                    .iter()
                    .map(|open| open.id.clone())
                    .collect();
                if !open.is_empty() {
                    self.finish(agent, open, Outcome::Done).await;
                    progress = true;
                }
                if self.model.armed[agent] {
                    self.claim(agent, true).await;
                    if let Some(open) = self.model.open[agent].front() {
                        let input = open.id.clone();
                        self.finish(agent, vec![input], Outcome::Done).await;
                        progress = true;
                    }
                }
            }
            if !progress {
                break;
            }
        }
    }

    /// The checks of PRD 13 after the drain: each delivery is `done` or
    /// `failed`, and a failed delivery of an active member has all its
    /// attempts.
    async fn check_end(&mut self) {
        self.step = "the end".to_owned();
        let rows = self.read_rows().await;
        for row in &rows.deliveries {
            let at = format!("message {} for {}", row.0, row.1);
            assert!(
                row.2 == DeliveryState::Done.as_str() || row.2 == DeliveryState::Failed.as_str(),
                "after the drain the delivery of {at} is {}, not done or failed",
                row.2
            );
            let removed = rows
                .members
                .iter()
                .any(|(name, _, removed)| *name == row.1 && *removed);
            if row.2 == DeliveryState::Failed.as_str() && !removed {
                assert_eq!(
                    row.3, ATTEMPTS_TO_FAIL,
                    "a failed delivery of {at} has {ATTEMPTS_TO_FAIL} attempts"
                );
            }
        }
    }
}

/// #286: the revisions of the room and the member (roster, brief, prompt),
/// and `seen` of the member, in the same order.
#[derive(Debug, Clone, Copy)]
struct Revs {
    current: [u32; 3],
    seen: [u32; 3],
}

/// The deny reason of a request that Stop turn denied
/// (`docs/design-m3.md`, section 10.2).
const STOP_REASON: &str = "stopped by the human";

// ----- M3 (#286): the operations of the actor, the human and the startup -----
//
// The test plays the actor of each agent as the machine of
// `docs/design-m3.md` does it: it makes the supervisor writes of each step
// in the order of section 6.4 (`Effect` of each step), and the hub commands
// of the steps. A crash can come between two steps. After each step the
// checks of `check_m3` compare the supervisor tables with the model:
//
// - each `approvals` row, and an open row only in a running turn of an
//   active agent (`close_all_open_approvals` at each startup);
// - each `sessions` row, at most one open row for each member, no open row
//   for a removed member, `start_facts` of each agent (the handoff note is
//   never lost once the old row ended, section 8.6), and `one_adopter`;
// - the room events of the supervisor (section 11.2) and `after_tokens`;
// - the parts of each batch against the revisions and `seen` (sections 8.5
//   and 11.4), and `seen` after `ResetSeen` and after a done turn.
//
// What this test does not prove:
//
// - The actor itself. The test makes the supervisor writes, and its `crash`
//   calls `close_all_open_approvals` itself. A fault of the actor (an answer
//   sent to the driver before its record, an end with a note in two
//   statements) or a startup that does not close the open rows is not in
//   its reach. The actor tests and the scenario test own these.
// - The decisions of the machine at `UnknownSession`. The model ends a lost
//   `restarted` row that is not ready as the machine asks (#306: the row of
//   a handoff keeps the note, a row of a Start fresh does not), and checks
//   the store and `start_facts`. The machine properties check the choice.
// - The decision of the machine for a stopped turn: the test itself
//   finishes it `Done`. The machine properties check that decision.
impl Runner2 {
    async fn revs(&mut self, agent: usize) -> Revs {
        let (roster, brief, prompt, seen): (i64, i64, i64, String) = sqlx::query_as(
            "SELECT r.roster_rev, r.brief_rev, m.prompt_rev, m.seen_json \
             FROM members m JOIN rooms r ON r.id = m.room_id WHERE m.id = ?",
        )
        .bind(self.agents[agent].as_str())
        .fetch_one(&mut self.raw)
        .await
        .unwrap();
        let seen: serde_json::Value = serde_json::from_str(&seen).unwrap();
        let part = |name: &str| u32::try_from(seen[name].as_u64().unwrap_or(0)).unwrap();
        Revs {
            current: [roster, brief, prompt].map(|rev| u32::try_from(rev).unwrap()),
            seen: [part("roster"), part("brief"), part("prompt")],
        }
    }

    /// The agent has an actor that runs: it is active, and its room is not
    /// closed.
    fn actor_runs(&self, agent: usize) -> bool {
        !self.model.removed[agent] && self.model.state != RoomState::Closed
    }

    /// `close_approvals` of the actor: each open request of the agent, or
    /// the one request of `permission`.
    async fn close_requests(&mut self, agent: usize, permission: Option<&str>) {
        let closed = self
            .h
            .store()
            .supervisor()
            .close_approvals(
                &self.agents[agent],
                permission.map(PermissionId::from).as_ref(),
            )
            .await
            .unwrap();
        let mut got: Vec<String> = closed.iter().map(|row| row.id.to_string()).collect();
        let mut expected = Vec::new();
        for row in &mut self.m3.approvals {
            if row.agent == agent
                && row.state == ApprovalState::Open
                && permission.is_none_or(|permission| row.permission == permission)
            {
                row.state = ApprovalState::Closed;
                expected.push(row.id.clone());
            }
        }
        got.sort();
        expected.sort();
        assert_eq!(
            got, expected,
            "{}: the rows that close_approvals closed for {}",
            self.step, self.names[agent]
        );
    }

    /// The actors that the hub stopped (`stop_member`): each one closes its
    /// requests, and a removed agent ends its session row.
    async fn stop_actors(&mut self) {
        let stops = std::mem::take(&mut *lock(&self.h.rec.stops));
        for (member, end_session) in stops {
            let Who::Agent(agent) = self.who(&member.0) else {
                panic!("{}: stop_member of the human", self.step);
            };
            self.close_requests(agent, None).await;
            if end_session && let Some(row) = self.m3.open_row(agent).cloned() {
                self.h
                    .store()
                    .supervisor()
                    .end_open_session(&member, &SessionId::from(row.vendor.as_str()), false)
                    .await
                    .unwrap();
                self.m3.open_row_mut(agent).unwrap().ended = true;
            }
        }
    }

    async fn check_m3(&mut self) {
        let room = self.room.0.clone();
        // The approvals.
        let rows: Vec<(String, String, String, bool, bool)> = sqlx::query_as(
            "SELECT id, member_id, state, remember, revoked_at IS NOT NULL \
             FROM approvals WHERE room_id = ? ORDER BY id",
        )
        .bind(&room)
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        let got: Vec<(String, String, String, bool, bool)> = rows
            .into_iter()
            .map(|(id, member, state, remember, revoked)| {
                (id, self.name_of_id(&member), state, remember, revoked)
            })
            .collect();
        let mut expected: Vec<(String, String, String, bool, bool)> = self
            .m3
            .approvals
            .iter()
            .map(|row| {
                (
                    row.id.clone(),
                    self.names[row.agent].clone(),
                    row.state.as_str().to_owned(),
                    row.remember,
                    row.revoked,
                )
            })
            .collect();
        expected.sort();
        assert_eq!(got, expected, "{}: the approvals", self.step);
        // An open row always has a live request: a turn of an active agent
        // runs (section 7.3).
        for row in &self.m3.approvals {
            if row.state == ApprovalState::Open {
                let runs = self.model.open[row.agent]
                    .iter()
                    .any(|open| open.turn.is_some());
                assert!(
                    runs && !self.model.removed[row.agent],
                    "{}: the open request {} of {} has no running turn",
                    self.step,
                    row.id,
                    self.names[row.agent]
                );
            }
        }

        // The sessions.
        #[allow(clippy::type_complexity)]
        let rows: Vec<(String, String, String, String, bool, Option<String>, bool)> =
            sqlx::query_as(
                "SELECT s.id, s.member_id, s.vendor_session_id, s.origin, \
                   s.ended_at IS NOT NULL, s.handoff_note, s.ready_at IS NOT NULL \
                 FROM sessions s JOIN members m ON m.id = s.member_id \
                 WHERE m.room_id = ? ORDER BY s.id",
            )
            .bind(&room)
            .fetch_all(&mut self.raw)
            .await
            .unwrap();
        let got: Vec<_> = rows
            .into_iter()
            .map(|(id, member, vendor, origin, ended, note, ready)| {
                (
                    id,
                    self.name_of_id(&member),
                    vendor,
                    origin,
                    ended,
                    note,
                    ready,
                )
            })
            .collect();
        let names = &self.names;
        let mut expected: Vec<_> = self
            .m3
            .sessions
            .iter()
            .enumerate()
            .flat_map(|(agent, rows)| {
                rows.iter().map(move |row| {
                    (
                        row.id.clone(),
                        names[agent].clone(),
                        row.vendor.clone(),
                        row.origin.as_str().to_owned(),
                        row.ended,
                        row.note.clone(),
                        row.ready,
                    )
                })
            })
            .collect();
        expected.sort();
        assert_eq!(got, expected, "{}: the session rows", self.step);
        for agent in 0..self.n() {
            let open = self.m3.sessions[agent]
                .iter()
                .filter(|row| !row.ended)
                .count();
            assert!(
                open <= usize::from(!self.model.removed[agent]),
                "{}: {} has {open} open session rows",
                self.step,
                self.names[agent]
            );
            // What the next actor reads (section 6.5).
            let facts = self
                .h
                .store()
                .supervisor()
                .start_facts(&self.agents[agent])
                .await
                .unwrap();
            let got: Facts3 = (
                facts
                    .open_session
                    .map(|open| (open.vendor.as_str().to_owned(), open.origin, open.ready)),
                facts.adopt.map(|id| id.as_str().to_owned()),
                facts.handoff_note,
            );
            assert_eq!(
                got,
                self.m3.facts(agent),
                "{}: the start facts of {}",
                self.step,
                self.names[agent]
            );
        }
        // `one_adopter`: one active member for each adopted session.
        let twice: Vec<(String, i64)> = sqlx::query_as(
            "SELECT adopt_session, COUNT(*) FROM members \
             WHERE adopt_session IS NOT NULL AND removed_at IS NULL \
             GROUP BY adopt_session HAVING COUNT(*) > 1",
        )
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        assert!(twice.is_empty(), "{}: two adopters: {twice:?}", self.step);

        // The room events of the supervisor and of the Edit.
        let events: Vec<RoomEventKind> = self
            .h
            .store()
            .room_events(&self.room, Some(0), 100_000)
            .await
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .filter(|kind| {
                matches!(
                    kind,
                    RoomEventKind::Compacted { .. }
                        | RoomEventKind::CompactionFailed { .. }
                        | RoomEventKind::Restarted { .. }
                        | RoomEventKind::RestartFailed { .. }
                        | RoomEventKind::MemberEdited { .. }
                )
            })
            .collect();
        assert_eq!(events, self.m3.events, "{}: the M3 room events", self.step);
    }

    /// An approval row that an operation names: an open row when `pick`
    /// prefers one and one exists.
    fn pick_approval(&self, pick: u8) -> Option<usize> {
        let all = self.m3.approvals.len();
        if all == 0 {
            return None;
        }
        let open: Vec<usize> = (0..all)
            .filter(|index| self.m3.approvals[*index].state == ApprovalState::Open)
            .collect();
        Some(if !open.is_empty() && !pick.is_multiple_of(4) {
            open[usize::from(pick) % open.len()]
        } else {
            usize::from(pick) % all
        })
    }

    /// The agent `pick` of the agents whose turn runs.
    fn running(&self, pick: usize) -> Option<usize> {
        let running: Vec<usize> = (0..self.n())
            .filter(|agent| {
                self.actor_runs(*agent)
                    && self.model.open[*agent]
                        .iter()
                        .any(|open| open.turn.is_some())
            })
            .collect();
        (!running.is_empty()).then(|| running[pick % running.len()])
    }

    /// `Op2::AskTurn`: the requests of one turn, their answers and the end
    /// of the turn, in one operation, so that they are likely at the normal
    /// count of cases.
    async fn ask_turn(&mut self, agent: usize, answers: &[u8], end: u8) {
        self.send(Who::Human, &[To::Agent(agent)], false, None, false)
            .await;
        self.step.push_str(": the claim");
        let before = self.model.open[agent].len();
        self.claim(agent, true).await;
        if self.model.open[agent].len() == before || !self.actor_runs(agent) {
            return;
        }
        for (index, answer) in answers.iter().enumerate() {
            self.step.push_str(": a request");
            let rows = self.m3.approvals.len();
            self.ask(agent, u8::try_from(index).unwrap()).await;
            // An adopted agent with no session row yet runs no turn row, so
            // its turn writes no request.
            if *answer < 4 && self.m3.approvals.len() > rows {
                self.step.push_str(": its answer");
                // The newest row: the request of this step.
                self.answer_row(rows, *answer).await;
                if *answer == 3 {
                    return;
                }
            }
        }
        let inputs: Vec<String> = self.model.open[agent]
            .iter()
            .map(|open| open.id.clone())
            .collect();
        match end {
            0 => self.finish(agent, inputs, Outcome::Done).await,
            1 => self.finish(agent, inputs, Outcome::CountedRetry).await,
            2 => self.stop_turn(agent).await,
            3 => {}
            _ => {
                self.step.push_str(": a crash with open requests");
                self.crash().await;
            }
        }
    }

    async fn ask(&mut self, agent: usize, key: u8) {
        if !self.actor_runs(agent) {
            return;
        }
        let Some(turn) = self.model.open[agent]
            .iter()
            .rev()
            .find_map(|open| open.turn.clone())
        else {
            return;
        };
        let permission = self.m3.next("p");
        let new = NewApproval {
            member_id: self.agents[agent].clone(),
            room_id: self.room.clone(),
            turn_id: Some(TurnId::from(turn.as_str())),
            permission_id: PermissionId::from(permission.as_str()),
            tool: "Bash".to_owned(),
            input_json: "{}".to_owned(),
            match_key: format!("k{}", key % 3),
            note: None,
        };
        let row = self
            .h
            .store()
            .supervisor()
            .open_approval(&new)
            .await
            .unwrap();
        assert_eq!(row.state, ApprovalState::Open, "{}", self.step);
        self.m3.approvals.push(Appr3 {
            id: row.id.to_string(),
            agent,
            permission,
            state: ApprovalState::Open,
            remember: false,
            revoked: false,
        });
        self.check(&[]).await;
    }

    /// One answer of the human. The store refuses an answer to a row that
    /// is not open (`Conflict`): the tray shows it, but its request ended.
    async fn answer(&mut self, pick: u8, answer: u8) {
        let Some(index) = self.pick_approval(pick) else {
            return;
        };
        self.answer_row(index, answer).await;
    }

    async fn answer_row(&mut self, index: usize, answer: u8) {
        let row = self.m3.approvals[index].clone();
        let (state, remember, reason) = match answer % 4 {
            0 => (ApprovalState::Allowed, false, None),
            1 => (ApprovalState::Allowed, true, None),
            2 => (ApprovalState::Denied, false, Some("no")),
            _ => (ApprovalState::Denied, false, Some(STOP_REASON)),
        };
        let result = self
            .h
            .store()
            .supervisor()
            .answer_approval(&ApprovalId::from(row.id.as_str()), state, remember, reason)
            .await;
        if row.state != ApprovalState::Open {
            assert!(
                matches!(result, Err(StoreError::Conflict(_))),
                "{}: an answer to the {} row {}: {result:?}",
                self.step,
                row.state.as_str(),
                row.id
            );
            self.check(&[]).await;
            return;
        }
        let answered = result.unwrap();
        assert_eq!(
            (answered.state, answered.remember),
            (state, remember),
            "{}",
            self.step
        );
        let model = &mut self.m3.approvals[index];
        model.state = state;
        model.remember = remember;
        if answer % 4 == 3 {
            // Deny and stop: the stop of the turn (section 10.2).
            self.stop_turn(row.agent).await;
        } else {
            self.check(&[]).await;
        }
    }

    async fn close_request(&mut self, pick: u8) {
        let Some(index) = self.pick_approval(pick) else {
            return;
        };
        let row = self.m3.approvals[index].clone();
        self.close_requests(row.agent, Some(&row.permission)).await;
        self.check(&[]).await;
    }

    async fn revoke(&mut self, pick: u8) {
        let rules: Vec<usize> = (0..self.m3.approvals.len())
            .filter(|index| self.m3.approvals[*index].remember)
            .collect();
        let index = if rules.is_empty() || pick.is_multiple_of(3) {
            match self.pick_approval(pick) {
                Some(index) => index,
                None => return,
            }
        } else {
            rules[usize::from(pick) % rules.len()]
        };
        let row = self.m3.approvals[index].clone();
        let result = self
            .h
            .store()
            .revoke_rule(&ApprovalId::from(row.id.as_str()))
            .await;
        if row.remember && !row.revoked {
            result.unwrap();
            self.m3.approvals[index].revoked = true;
        } else {
            assert!(
                matches!(result, Err(StoreError::NotFound(_))),
                "{}: a revoke of a row that is not a rule: {result:?}",
                self.step
            );
        }
        self.check(&[]).await;
    }

    /// Stop turn (section 10.2): each open request gets a deny and stop
    /// answer, the turn ends `Interrupted`, and its deliveries are `done`.
    async fn stop_turn(&mut self, agent: usize) {
        let inputs: Vec<String> = self.model.open[agent]
            .iter()
            .map(|open| open.id.clone())
            .collect();
        if inputs.is_empty() || !self.actor_runs(agent) {
            self.check(&[]).await;
            return;
        }
        for index in 0..self.m3.approvals.len() {
            let row = self.m3.approvals[index].clone();
            if row.agent != agent || row.state != ApprovalState::Open {
                continue;
            }
            self.h
                .store()
                .supervisor()
                .answer_approval(
                    &ApprovalId::from(row.id.as_str()),
                    ApprovalState::Denied,
                    false,
                    Some(STOP_REASON),
                )
                .await
                .unwrap();
            self.m3.approvals[index].state = ApprovalState::Denied;
        }
        self.step.push_str(": the end of the stopped turn");
        self.finish(agent, inputs, Outcome::Done).await;
    }

    /// A room event of the actor (section 11.2).
    async fn member_event(&mut self, agent: usize, kind: RoomEventKind) {
        let answer = self
            .h
            .hub
            .member_event(self.agents[agent].clone(), kind.clone())
            .await;
        self.accepted(answer);
        self.m3.events.push(kind);
    }

    /// A turn with no delivery of the actor: the handoff request turn or a
    /// first turn. It counts in the turn rate (design-m2, decision 9).
    async fn side_turn(&mut self, agent: usize, session: &str, trigger: TurnTrigger) {
        let id = self.m3.next(&format!("{}-turn", trigger.as_str()));
        self.h
            .store()
            .supervisor()
            .begin_turn(&NewTurn {
                id: TurnId::from(id.as_str()),
                member: self.agents[agent].clone(),
                session: SessionRowId::from(session),
                trigger,
                input: String::new(),
            })
            .await
            .unwrap();
        self.model.turns.push(Turn2 {
            id,
            member: agent,
            started_at: self.model.now,
            counted: true,
        });
        // The supervisor claims at the end of its step, as after each turn.
        // The turn can close the turn rate gate (`TurnLimit`) of a pending
        // delivery that waited for a slot: that claim writes the hold and
        // its timer.
        self.model.armed[agent] = true;
    }

    /// A new session row of the agent (`OpenSession`).
    async fn open_row(&mut self, agent: usize, vendor: String, origin: SessionOrigin) -> String {
        let id = self
            .h
            .store()
            .supervisor()
            .open_session(
                &self.agents[agent],
                &SessionId::from(vendor.as_str()),
                origin,
                Route::Subscription,
                0,
            )
            .await
            .unwrap();
        self.sessions[agent] = Some(id.clone());
        self.m3.sessions[agent].push(Sess3 {
            id: id.as_str().to_owned(),
            vendor,
            origin,
            ended: false,
            note: None,
            ready: false,
        });
        id.as_str().to_owned()
    }

    /// The first turn of the open row completes: `MarkReady`.
    async fn first_turn(&mut self, agent: usize, row: &str) {
        self.side_turn(agent, row, TurnTrigger::Start).await;
        self.check(&[]).await;
        let vendor = SessionId::from(self.m3.open_row_mut(agent).unwrap().vendor.as_str());
        self.h
            .store()
            .supervisor()
            .mark_session_ready(&self.agents[agent], &vendor)
            .await
            .unwrap();
        self.m3.open_row_mut(agent).unwrap().ready = true;
    }

    /// A compaction step (section 8.3), or a provider compaction in a turn.
    async fn compact(&mut self, agent: usize, lag: u8, crash: Option<u8>, fail: bool) {
        if !self.actor_runs(agent) {
            return;
        }
        let member = self.agents[agent].clone();
        if fail {
            self.member_event(
                agent,
                RoomEventKind::CompactionFailed {
                    member,
                    trigger: ContextTrigger::Human,
                },
            )
            .await;
            self.check(&[]).await;
            return;
        }
        self.member_event(
            agent,
            RoomEventKind::Compacted {
                member: member.clone(),
                cause: CompactionCause::Requested,
                trigger: Some(ContextTrigger::Human),
                before_tokens: Some(1000),
                after_tokens: None,
            },
        )
        .await;
        self.check(&[]).await;
        if crash == Some(0) {
            self.crash().await;
            return;
        }
        // `ResetSeen` with the revisions of the card of the process. The
        // card is older than the room when an update came in a turn.
        let before = self.revs(agent).await;
        let older = |part: usize| u32::from(lag >> part & 1);
        let card = ContextRevs {
            roster: before.current[0].saturating_sub(older(0)),
            brief: before.current[1].saturating_sub(older(1)),
            prompt: before.current[2].saturating_sub(older(2)),
        };
        let answer = self.h.hub.reset_seen(member.clone(), card).await;
        self.accepted(answer);
        let after = self.revs(agent).await;
        let card = [card.roster, card.brief, card.prompt];
        let lower: [u32; 3] = std::array::from_fn(|part| before.seen[part].min(card[part]));
        assert_eq!(
            after.seen, lower,
            "{}: seen after ResetSeen is the smaller value of seen and the card",
            self.step
        );
        self.check(&[]).await;
        if crash == Some(1) {
            self.crash().await;
            return;
        }
        let answer = self.h.hub.measure_compaction(member.clone(), 400).await;
        self.accepted(answer);
        // The last compaction of the member with no measure gets it.
        if let Some(RoomEventKind::Compacted { after_tokens, .. }) =
            self.m3.events.iter_mut().rev().find(|kind| {
                matches!(kind, RoomEventKind::Compacted { member: m, after_tokens: None, .. } if *m == member)
            })
        {
            *after_tokens = Some(400);
        }
        self.check(&[]).await;
    }

    /// An Edit (section 10.1): a new role or a new prompt adds
    /// `roster_rev + 1` (M5) and `prompt_rev + 1`.
    async fn edit(&mut self, agent: usize, change: u8) {
        let members = self.h.store().members(&self.room).await.unwrap();
        let old = members
            .iter()
            .find(|member| member.id == self.agents[agent])
            .unwrap()
            .agent_settings();
        let mut new = old.clone();
        let tag = self.m3.next("edit");
        match change % 5 {
            0 => new.role = format!("role {tag}"),
            1 => new.prompt = format!("prompt {tag}"),
            2 => new.model = old.model.is_none().then(|| "m-1".to_owned()),
            3 => {
                new.context_policy = match old.context_policy {
                    ContextPolicy::Compact => ContextPolicy::Restart,
                    ContextPolicy::Restart => ContextPolicy::Manual,
                    ContextPolicy::Manual => ContextPolicy::Compact,
                };
            }
            _ => new.compact_threshold = if old.compact_threshold == 60 { 80 } else { 60 },
        }
        let before = self.revs(agent).await;
        let answer = self
            .h
            .hub
            .edit_member(self.agents[agent].clone(), new.clone())
            .await;
        if self.model.removed[agent] {
            self.refused(answer, "MemberNotFound").await;
            return;
        }
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        self.accepted(answer);
        let after = self.revs(agent).await;
        let role = new.role != old.role;
        let prompt = new.prompt != old.prompt;
        assert_eq!(
            [
                after.current[0] - before.current[0],
                after.current[2] - before.current[2]
            ],
            // M5 (`docs/design-m5.md`, section 12.3): a new prompt also adds
            // 1 to `roster_rev`.
            [u32::from(role || prompt), u32::from(role || prompt)],
            "{}: the roster and prompt revisions after the Edit",
            self.step
        );
        self.m3.events.push(RoomEventKind::MemberEdited {
            member: self.agents[agent].clone(),
        });
        self.check(&[]).await;
    }

    /// A restart with handoff (section 8.6), step by step, with a crash
    /// after the last step when `crash`. Each crash point of 8.6: before
    /// the note, after the note, after the new row opened.
    async fn handoff(&mut self, agent: usize, steps: u8, crash: bool) {
        if !self.actor_runs(agent) || !self.model.open[agent].is_empty() {
            return;
        }
        let Some(old) = self.m3.open_row(agent).cloned() else {
            return;
        };
        let steps = steps % 4 + 1;
        self.step.push_str(": the handoff turn");
        self.side_turn(agent, &old.id, TurnTrigger::Handoff).await;
        self.check(&[]).await;
        if steps >= 2 {
            self.step.push_str(": EndSessionWithNote");
            let note = self.m3.next("note");
            self.h
                .store()
                .supervisor()
                .end_session_with_note(&SessionRowId::from(old.id.as_str()), &note)
                .await
                .unwrap();
            let row = self.m3.open_row_mut(agent).unwrap();
            row.ended = true;
            row.note = Some(note);
            self.check(&[]).await;
        }
        if steps >= 3 {
            self.step.push_str(": the new row");
            let vendor = self.m3.next("vendor");
            self.open_row(agent, vendor, SessionOrigin::Restarted).await;
            self.check(&[]).await;
        }
        if steps >= 4 {
            self.step.push_str(": the first turn");
            let row = self.m3.open_row(agent).unwrap().id.clone();
            self.first_turn(agent, &row).await;
            self.member_event(
                agent,
                RoomEventKind::Restarted {
                    member: self.agents[agent].clone(),
                    reason: RestartReason::Handoff,
                    trigger: Some(ContextTrigger::Human),
                },
            )
            .await;
            self.check(&[]).await;
        }
        if crash {
            self.step.push_str(": the crash");
            self.crash().await;
        }
    }

    /// The start of a new actor (section 6.5): it reads the start facts
    /// and completes what waits. `lost`: see `Op2::Resume`.
    async fn resume(&mut self, agent: usize, lost: Option<bool>) {
        if !self.actor_runs(agent) || !self.model.open[agent].is_empty() {
            return;
        }
        let (open, adopt, note) = self.m3.facts(agent);
        match (open, adopt) {
            (Some((vendor, SessionOrigin::Restarted, false)), _) if lost.is_some() => {
                let crash = lost == Some(true);
                // #306: `UnknownSession` at the resume. The row of a handoff
                // keeps the note as it ends (`keep_note`), in one statement;
                // the row of a Start fresh ends with no note.
                let keep = note.is_some();
                self.step.push_str(": the lost session");
                let ended = self
                    .h
                    .store()
                    .supervisor()
                    .end_open_session(&self.agents[agent], &SessionId::from(vendor.as_str()), keep)
                    .await
                    .unwrap();
                assert!(ended, "{}: the open row did not end", self.step);
                let row = self.m3.open_row_mut(agent).unwrap();
                row.ended = true;
                row.note = if keep { note.clone() } else { None };
                self.check(&[]).await;
                if crash {
                    self.crash().await;
                    return;
                }
                // The new session runs the same first turn.
                let vendor = self.m3.next("vendor");
                let row = self.open_row(agent, vendor, SessionOrigin::Restarted).await;
                self.check(&[]).await;
                self.first_turn(agent, &row).await;
            }
            (None, Some(vendor)) => {
                // Section 9.3: the adopted session is durable at the resume.
                let row = self.open_row(agent, vendor, SessionOrigin::Adopted).await;
                self.check(&[]).await;
                self.first_turn(agent, &row).await;
            }
            (Some((_, origin, false)), _) if origin != SessionOrigin::Started => {
                // The first turn runs again (an adoption, a handoff with the
                // note, a Start fresh).
                let row = self.m3.open_row(agent).unwrap().id.clone();
                self.first_turn(agent, &row).await;
            }
            (None, None) => {
                // A new session; with a note, the handoff first turn.
                let origin = if note.is_some() {
                    SessionOrigin::Restarted
                } else {
                    SessionOrigin::Started
                };
                let vendor = self.m3.next("vendor");
                let row = self.open_row(agent, vendor, origin).await;
                self.check(&[]).await;
                self.first_turn(agent, &row).await;
            }
            _ => {}
        }
        self.check(&[]).await;
    }

    /// Start fresh (section 9.4): the end of the open row, then a new
    /// session with its first turn and the room event.
    async fn start_fresh(&mut self, agent: usize, crash: bool) {
        if !self.actor_runs(agent) || !self.model.open[agent].is_empty() {
            return;
        }
        if let Some(row) = self.m3.open_row(agent).cloned() {
            self.h
                .store()
                .supervisor()
                .end_open_session(
                    &self.agents[agent],
                    &SessionId::from(row.vendor.as_str()),
                    false,
                )
                .await
                .unwrap();
            self.m3.open_row_mut(agent).unwrap().ended = true;
            self.check(&[]).await;
        }
        if crash {
            self.crash().await;
            return;
        }
        let vendor = self.m3.next("vendor");
        let row = self.open_row(agent, vendor, SessionOrigin::Restarted).await;
        self.check(&[]).await;
        self.first_turn(agent, &row).await;
        self.member_event(
            agent,
            RoomEventKind::Restarted {
                member: self.agents[agent].clone(),
                reason: RestartReason::StartFresh,
                trigger: None,
            },
        )
        .await;
        self.check(&[]).await;
    }

    /// The human adds an agent that adopts a session (section 9.2). A
    /// session that the app knows gives `SessionInUse`, also before the
    /// first resume of its adopter wrote a row.
    async fn adopt(&mut self, pick: u8, known: bool) {
        if self.model.active_agents().len() >= 6 {
            return;
        }
        let mut known_ids: Vec<String> = self
            .m3
            .sessions
            .iter()
            .flatten()
            .map(|row| row.vendor.clone())
            .chain(self.m3.adopt.iter().flatten().cloned())
            .collect();
        known_ids.sort();
        known_ids.dedup();
        let vendor = if known && !known_ids.is_empty() {
            known_ids[usize::from(pick) % known_ids.len()].clone()
        } else {
            self.m3.next("adopt")
        };
        let index = self.n();
        let name = format!("a{index}");
        let member = NewMember {
            agent: NewAgent {
                name: name.clone(),
                role: "worker".to_owned(),
                provider: ProviderId::from("test-provider"),
                model: None,
                effort: None,
                prompt: String::new(),
                is_moderator: false,
                worktree: false,
                permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
                context_policy: None,
                compact_threshold: None,
            },
            catch_up: CatchUp {
                kind: CatchUpKind::None,
                count: 0,
            },
            adopt: Some(AdoptSession {
                session_id: SessionId::from(vendor.as_str()),
                cwd: self.h.dir.path().to_str().unwrap().to_owned(),
                terminal_closed: true,
            }),
        };
        let answer = self.h.hub.add_member(self.room.clone(), member).await;
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        if self.m3.knows(&vendor, &self.model.removed) {
            self.refused(answer, "SessionInUse").await;
            return;
        }
        let view = self.accepted(answer);
        // The model grows by one agent. The supervisor starts its actor,
        // and the actor claims.
        lock(&self.h.rec.rooms).insert(view.id.clone(), self.room.clone());
        self.agents.push(view.id);
        self.names.push(name);
        self.sessions.push(None);
        let model = &mut self.model;
        model.n += 1;
        model.removed.push(false);
        model.open.push(VecDeque::new());
        model.last_turn_depth.push(None);
        model.agent_state.push("starting".to_owned());
        model.armed.push(true);
        model.timer.push(None);
        self.m3.sessions.push(Vec::new());
        self.m3.adopt.push(Some(vendor));
        self.check(&[]).await;
        // An adopter whose row ended: `adopt` of the member row then counts
        // no more (section 6.5). As one operation, so that it is likely at
        // the normal count of cases.
        if pick & 0x40 != 0 {
            self.step.push_str(": its resume");
            self.resume(index, None).await;
            if pick & 0x80 != 0 {
                self.step.push_str(": Start fresh");
                self.start_fresh(index, pick & 0x20 != 0).await;
            }
        }
    }

    /// The end of an M3 case: each actor that runs starts again (a resume
    /// completes an adoption, a handoff or a Start fresh), and no request
    /// stays open.
    async fn end_m3(&mut self) {
        for agent in 0..self.n() {
            self.step = format!("the end: the start of {}", self.names[agent]);
            self.resume(agent, None).await;
            if self.actor_runs(agent) {
                let (open, adopt, note) = self.m3.facts(agent);
                // A `started` row needs no first turn (M1): its `ready_at`
                // does not matter.
                let started = open
                    .is_some_and(|(_, origin, ready)| ready || origin == SessionOrigin::Started);
                assert!(
                    note.is_none() && adopt.is_none() && started,
                    "{}: a handoff note or an adoption waits after the start",
                    self.step
                );
            }
        }
        assert!(
            self.m3
                .approvals
                .iter()
                .all(|row| row.state != ApprovalState::Open),
            "the end: an approval row stays open"
        );
    }
}

// ----- M4 (#331): urgent posts, steers and Delete room -----
//
// The test plays the actor of a steer as the machine of `docs/design-m4.md`
// does it (section 7.6): `ClaimUrgent` only while a turn of the agent runs,
// and each steered input ends one time. A taken steer joins the one
// `FinishInputs` of its turn (section 7.4); a cancelled steer goes back
// with no attempt and no turn ID; a held steer gets a turn row of its own,
// which counts; a late held turn that ends interrupted goes back with its
// turn ID, so that the turn does not count; an exit returns the steer with
// no attempt and the turn input with one; Stop turn cancels a steer that did
// not start. A crash (`Op2::Crash`) with an open steer resets it as each
// `in_turn` delivery (`recover`).
//
// The checks, in addition to the M2 and M3 checks after each operation:
//
// - the `urgent` flag of each message row, the refusals of `check_urgent`
//   in their order, and one `urgent` call for each agent delivery of an
//   urgent post, after the commit and after the wakes of the post;
// - an urgent claim takes exactly the `pending` deliveries of urgent
//   messages of a member in a running room, carries no roster, brief or
//   `[you]`, writes no turn row and changes no `seen`; a steer that ends in
//   its own turn changes no `seen` either;
// - an urgent delivery is in at most one batch, and a steer batch holds
//   only urgent deliveries (`check_m4`);
// - Delete room: a room that is not closed is refused with no change; a
//   closed room leaves no row in any table, `room://deleted` comes one
//   time, and each later command is refused (or claims nothing) with no
//   row, no wake and no event (`check_deleted`).
impl Runner2 {
    /// The urgent claim of a steer into the running turn of `agent`.
    async fn urgent_claim(&mut self, agent: usize) {
        let input = self.new_input();
        let revs = self.revs(agent).await;
        let answer = self
            .h
            .hub
            .claim_urgent(self.agents[agent].clone(), InputId::from(input.as_str()))
            .await;
        let answer = self.accepted(answer);
        let model = &self.model;
        let claimable: Vec<Seq> = if model.removed[agent] || model.state != RoomState::Running {
            Vec::new()
        } else {
            model
                .deliveries
                .iter()
                .filter(|((seq, recipient), del)| {
                    *recipient == agent
                        && del.state == DeliveryState::Pending
                        && model.msg(*seq).urgent
                })
                .map(|((seq, _), _)| *seq)
                .collect()
        };
        match answer {
            Claim::Nothing if claimable.is_empty() => {}
            Claim::Batch(batch) if !claimable.is_empty() => {
                let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
                assert_eq!(
                    seqs, claimable,
                    "{}: the steer batch of {}",
                    self.step, self.names[agent]
                );
                assert!(
                    batch.roster.is_none() && batch.brief.is_none() && batch.you.is_none(),
                    "{}: a steer batch carries no roster, brief or [you]",
                    self.step
                );
                assert_eq!(batch.needs_routing, 0, "{}", self.step);
                for item in &batch.items {
                    let message = self.model.msg(item.seq);
                    assert_eq!(item.body, message.body, "{}", self.step);
                    assert_eq!(item.routing, ItemRouting::Plain, "{}", self.step);
                    // The invariant: an urgent delivery is in at most one
                    // batch. The open batches of the agent do not hold it.
                    assert!(
                        self.model.open[agent]
                            .iter()
                            .all(|open| !open.items.contains(&item.seq)),
                        "{}: message {} is in an open batch and in the steer batch",
                        self.step,
                        item.seq
                    );
                }
                for seq in &claimable {
                    let del = self.model.deliveries.get_mut(&(*seq, agent)).unwrap();
                    del.state = DeliveryState::InTurn;
                    del.input = Some(input.clone());
                }
                // The supervisor names the turn of the steer: the turn that
                // runs.
                let turn = self.model.open[agent]
                    .iter()
                    .find(|open| !open.urgent && open.turn.is_some())
                    .and_then(|open| open.turn.clone());
                self.model.open[agent].push_back(Open2 {
                    id: input,
                    turn,
                    carried: [None; 3],
                    urgent: true,
                    items: claimable,
                });
            }
            answer => panic!(
                "{}: the urgent claim of {} answered {answer:?}; the model expects {claimable:?}",
                self.step, self.names[agent]
            ),
        }
        // No turn row, no `seen` (design-m4 7.4).
        let after = self.revs(agent).await;
        assert_eq!(
            after.seen, revs.seen,
            "{}: the urgent claim changed seen",
            self.step
        );
        self.check(&[]).await;
    }

    /// The open steers of the agent, and its other open inputs.
    fn steers_of(&self, agent: usize) -> (Vec<String>, Vec<String>) {
        let (steers, others): (Vec<&Open2>, Vec<&Open2>) =
            self.model.open[agent].iter().partition(|open| open.urgent);
        (
            steers.iter().map(|open| open.id.clone()).collect(),
            others.iter().map(|open| open.id.clone()).collect(),
        )
    }

    /// Sets the turn of the open inputs `inputs` of the agent.
    fn set_turn(&mut self, agent: usize, inputs: &[String], turn: Option<String>) {
        for open in &mut self.model.open[agent] {
            if inputs.contains(&open.id) {
                open.turn.clone_from(&turn);
            }
        }
    }

    /// `Op2::SteerEnd`.
    async fn steer_end(&mut self, agent: usize, end: u8) {
        let (steers, turn_inputs) = self.steers_of(agent);
        if steers.is_empty() {
            self.check(&[]).await;
            return;
        }
        match end % 6 {
            0 => {
                self.step.push_str(": the turn takes the steers");
                let mut inputs = turn_inputs;
                inputs.extend(steers);
                self.finish(agent, inputs, Outcome::Done).await;
            }
            1 => {
                self.step.push_str(": the CLI cancels the steers");
                self.set_turn(agent, &steers, None);
                self.finish(agent, steers, Outcome::UncountedRetry).await;
            }
            2 | 3 => {
                if !turn_inputs.is_empty() {
                    self.step.push_str(": the turn ends");
                    self.finish(agent, turn_inputs, Outcome::Done).await;
                }
                self.step.push_str(": the held turn");
                // The turn row of the held steer (row 16 of section 7.6).
                let turn = match self.sessions[agent].clone() {
                    Some(session) => {
                        let id = self.m3.next("held-turn");
                        self.h
                            .store()
                            .supervisor()
                            .begin_turn(&NewTurn {
                                id: TurnId::from(id.as_str()),
                                member: self.agents[agent].clone(),
                                session,
                                trigger: TurnTrigger::Delivery,
                                input: String::new(),
                            })
                            .await
                            .unwrap();
                        self.model.turns.push(Turn2 {
                            id: id.clone(),
                            member: agent,
                            started_at: self.model.now,
                            counted: true,
                        });
                        Some(id)
                    }
                    None => None,
                };
                self.set_turn(agent, &steers, turn);
                let seen = self.revs(agent).await.seen;
                let outcome = if end % 6 == 2 {
                    Outcome::Done
                } else {
                    Outcome::UncountedRetry
                };
                self.finish(agent, steers, outcome).await;
                // `finish_revs` writes nothing for a steer (design-m4 7.4).
                assert_eq!(
                    self.revs(agent).await.seen,
                    seen,
                    "{}: the end of a held steer changed seen",
                    self.step
                );
            }
            4 => {
                self.step.push_str(": the process exits");
                self.set_turn(agent, &steers, None);
                self.finish(agent, steers, Outcome::UncountedRetry).await;
                if !turn_inputs.is_empty() {
                    self.finish(agent, turn_inputs, Outcome::CountedRetry).await;
                }
            }
            _ => {
                self.step.push_str(": Stop turn cancels the steers");
                self.set_turn(agent, &steers, None);
                self.finish(agent, steers, Outcome::UncountedRetry).await;
                self.stop_turn(agent).await;
            }
        }
    }

    /// `Op2::SteerTurn`.
    async fn steer_turn(&mut self, agent: usize, normal: bool, end: u8, then: SteerThen) {
        let runs = |runner: &Self| {
            runner.actor_runs(agent)
                && runner.model.open[agent]
                    .iter()
                    .any(|open| !open.urgent && open.turn.is_some())
        };
        if !runs(self) {
            self.step.push_str(": a task");
            self.send(Who::Human, &[To::Agent(agent)], false, None, false)
                .await;
            self.step.push_str(": the claim");
            self.claim(agent, true).await;
        }
        if normal {
            self.step.push_str(": a message that is not urgent");
            self.send(Who::Human, &[To::Agent(agent)], false, None, false)
                .await;
        }
        self.step.push_str(": the urgent post");
        self.post_draft(Who::Human, &[To::Agent(agent)], false, None, false, true)
            .await;
        if runs(self) {
            self.step.push_str(": the urgent claim");
            self.urgent_claim(agent).await;
            let end = end % STEER_TURN_ENDS;
            if end >= STEER_TURN_OPEN {
                self.step.push_str(": the steer stays open");
                self.steer_then(agent, then).await;
            } else {
                self.step.push_str(": the end");
                self.steer_end(agent, end).await;
            }
        }
    }

    /// The operation `then` directly after a steer of `agent` that stays
    /// open.
    async fn steer_then(&mut self, agent: usize, then: SteerThen) {
        match then {
            SteerThen::Nothing => {}
            SteerThen::Crash => {
                self.step.push_str(": a crash");
                self.crash().await;
            }
            SteerThen::StopTurn => {
                self.step.push_str(": Stop turn");
                self.stop_turn(agent).await;
            }
            SteerThen::Remove => {
                self.step.push_str(": the remove of the agent");
                self.remove(agent).await;
            }
            SteerThen::Room(action) => {
                self.step.push_str(&format!(": {action:?}"));
                self.room_action(action).await;
            }
            SteerThen::Delete => {
                self.step.push_str(": Delete room");
                self.delete(true).await;
            }
        }
    }

    /// `Op2::Delete`.
    async fn delete(&mut self, close: bool) {
        if close && self.model.state != RoomState::Closed {
            self.step.push_str(": the close");
            self.room_action(RoomAction::Close).await;
            self.step.push_str(": the delete");
        }
        let answer = self.h.hub.delete_room(self.room.clone()).await;
        if self.model.state != RoomState::Closed {
            let expected = format!("InvalidRoomState({})", self.model.state);
            self.refused(answer, &expected).await;
            return;
        }
        let deleted = self.accepted(answer);
        let mut got: Vec<String> = deleted
            .members
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        got.sort();
        let mut expected: Vec<String> = self
            .agents
            .iter()
            .chain([&self.human])
            .map(|id| id.as_str().to_owned())
            .collect();
        expected.sort();
        assert_eq!(
            got, expected,
            "{}: the members of the deleted room",
            self.step
        );
        self.deleted = true;
        self.check_deleted(true).await;
    }

    /// A deleted room leaves no row, and the hub serves on: a barrier
    /// command, then the effects (`room://deleted` one time when `event`,
    /// else nothing) and the rows.
    async fn check_deleted(&mut self, event: bool) {
        // Any answer: the barrier only proves that the hub handled each
        // command before it.
        let barrier = self.h.hub.mark_read(self.room.clone(), 0).await;
        assert!(
            !self.h.task.as_ref().unwrap().is_finished(),
            "{}: the hub task ended (barrier: {barrier:?})",
            self.step
        );
        let problems = self.h.rec.take_problems();
        assert!(
            problems.is_empty(),
            "{}: the hooks found broken rules: {problems:#?}",
            self.step
        );
        let seen = self.h.rec.take_seen();
        let expected = if event {
            vec![Seen::Deleted {
                room: self.room.clone(),
            }]
        } else {
            Vec::new()
        };
        assert_eq!(
            seen, expected,
            "{}: the effects of a deleted room",
            self.step
        );
        let ids: Vec<String> = self
            .agents
            .iter()
            .chain([&self.human])
            .map(|id| id.as_str().to_owned())
            .collect();
        let ids = serde_json::to_string(&ids).unwrap();
        let room = self.room.0.clone();
        let members = "(SELECT value FROM json_each(?2))";
        let queries = [
            (
                "rooms",
                "SELECT COUNT(*) FROM rooms WHERE id = ?1".to_owned(),
            ),
            (
                "members",
                format!("SELECT COUNT(*) FROM members WHERE room_id = ?1 OR id IN {members}"),
            ),
            (
                "messages",
                "SELECT COUNT(*) FROM messages WHERE room_id = ?1".to_owned(),
            ),
            (
                "deliveries",
                format!(
                    "SELECT COUNT(*) FROM deliveries WHERE room_id = ?1 OR recipient IN {members}"
                ),
            ),
            (
                "routing_decisions",
                "SELECT COUNT(*) FROM routing_decisions WHERE room_id = ?1".to_owned(),
            ),
            (
                "room_events",
                "SELECT COUNT(*) FROM room_events WHERE room_id = ?1".to_owned(),
            ),
            (
                "turns",
                format!("SELECT COUNT(*) FROM turns WHERE member_id IN {members}"),
            ),
            (
                "turn_events",
                "SELECT COUNT(*) FROM turn_events WHERE turn_id NOT IN (SELECT id FROM turns)"
                    .to_owned(),
            ),
            (
                "sessions",
                format!("SELECT COUNT(*) FROM sessions WHERE member_id IN {members}"),
            ),
            (
                "approvals",
                format!(
                    "SELECT COUNT(*) FROM approvals WHERE room_id = ?1 OR member_id IN {members}"
                ),
            ),
        ];
        for (table, sql) in queries {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(&room)
                .bind(&ids)
                .fetch_one(&mut self.raw)
                .await
                .unwrap();
            assert_eq!(
                count, 0,
                "{}: the deleted room left {count} rows in {table}",
                self.step
            );
        }
    }

    /// An operation after the delete: one hub command of its kind. The hub
    /// refuses it, or claims nothing, and nothing changes.
    async fn after_delete(&mut self, op: &Op2) {
        let input = InputId::from(self.new_input().as_str());
        let agent = |index: &usize| self.agents[index % self.n()].clone();
        let draft = |urgent: bool| MessageDraft {
            to: vec![self.names[0].clone()],
            body: "after the delete".to_owned(),
            kind: None,
            reply_to: None,
            urgent,
        };
        let refused = |what: &str, ok: bool, answer: String| {
            assert!(
                !ok,
                "{}: the hub accepted {what} for a deleted room: {answer}",
                self.step
            );
        };
        match op {
            Op2::Send { from, .. } | Op2::Urgent { from, .. } => {
                let origin = match from {
                    Some(index) => PostOrigin::Member(agent(index)),
                    None => PostOrigin::Human {
                        room: self.room.clone(),
                    },
                };
                let answer = self
                    .h
                    .hub
                    .post(origin, draft(matches!(op, Op2::Urgent { .. })))
                    .await;
                refused("a post", answer.is_ok(), format!("{answer:?}"));
            }
            Op2::Claim { agent: index, .. }
            | Op2::Turn { agent: index, .. }
            | Op2::AskTurn { agent: index, .. } => {
                let answer = self.h.hub.claim_deliveries(agent(index), input).await;
                let ok = matches!(answer, Ok(Claim::Batch(_) | Claim::Held(_)));
                refused("a claim", ok, format!("{answer:?}"));
            }
            Op2::UrgentClaim { agent: index } | Op2::SteerTurn { agent: index, .. } => {
                let answer = self.h.hub.claim_urgent(agent(index), input).await;
                let ok = matches!(answer, Ok(Claim::Batch(_) | Claim::Held(_)));
                refused("an urgent claim", ok, format!("{answer:?}"));
            }
            Op2::Finish { agent: index, .. }
            | Op2::SteerEnd { agent: index, .. }
            | Op2::StopTurn { agent: index } => {
                // A finish of an unknown member changes nothing; the rows
                // show it.
                let _ = self
                    .h
                    .hub
                    .finish_inputs(
                        agent(index),
                        vec![input],
                        Some(TurnId::from("turn-after-the-delete")),
                        InputOutcome::Done,
                    )
                    .await;
            }
            Op2::Room(action) => {
                let answer = self.h.hub.set_room_state(self.room.clone(), *action).await;
                refused("a room action", answer.is_ok(), format!("{answer:?}"));
            }
            Op2::Remove { agent: index } => {
                let answer = self.h.hub.remove_member(agent(index)).await;
                refused("a remove", answer.is_ok(), format!("{answer:?}"));
            }
            Op2::Settings(pick) => {
                let patch = RoomPatch {
                    brief: None,
                    settings: Some(settings_of(*pick)),
                };
                let answer = self.h.hub.update_room(self.room.clone(), patch).await;
                refused("new settings", answer.is_ok(), format!("{answer:?}"));
            }
            Op2::Advance(step) => {
                // The timer of the hub has no deadline of the room left.
                let by = STEPS[usize::from(*step) % STEPS.len()];
                self.clock.advance(by);
                self.model.now += by;
            }
            Op2::Crash | Op2::Split(_) => {
                let report = self.h.crash(None).await;
                assert_eq!(
                    report,
                    RecoveryReport::default(),
                    "{}: recover after the delete",
                    self.step
                );
                let closed = self
                    .h
                    .store()
                    .supervisor()
                    .close_all_open_approvals()
                    .await
                    .unwrap();
                assert!(closed.is_empty(), "{}", self.step);
            }
            Op2::Delete { .. } => {
                let answer = self.h.hub.delete_room(self.room.clone()).await;
                assert!(
                    matches!(answer, Err(HubError::RoomNotFound(_))),
                    "{}: a second delete: {answer:?}",
                    self.step
                );
            }
            _ => {
                let origin = PostOrigin::Human {
                    room: self.room.clone(),
                };
                let answer = self.h.hub.post(origin, draft(false)).await;
                refused("a post", answer.is_ok(), format!("{answer:?}"));
            }
        }
        self.check_deleted(false).await;
    }
}

/// #331: the M4 case: the M3 case with the M4 operations. A case whose room
/// is deleted ends with the checks of the deleted room; else it ends as the
/// M3 case.
async fn run_case4(case: Case2) {
    let mut runner = Runner2::start(&case).await;
    for (index, op) in case.ops.iter().enumerate() {
        runner.run(index, op).await;
    }
    if !runner.deleted {
        runner.drain().await;
        runner.check_end().await;
        runner.end_m3().await;
    }
    {
        use sqlx::Connection;
        let Runner2 { h, raw, .. } = runner;
        raw.close().await.unwrap();
        h.close().await;
    }
}

/// #286: the M3 case: the M2 case, then the start of each actor.
async fn run_case3(case: Case2) {
    let mut runner = Runner2::start(&case).await;
    for (index, op) in case.ops.iter().enumerate() {
        runner.run(index, op).await;
    }
    runner.drain().await;
    runner.check_end().await;
    runner.end_m3().await;
    {
        use sqlx::Connection;
        let Runner2 { h, raw, .. } = runner;
        raw.close().await.unwrap();
        h.close().await;
    }
}

async fn run_case2(case: Case2) {
    let mut runner = Runner2::start(&case).await;
    for (index, op) in case.ops.iter().enumerate() {
        runner.run(index, op).await;
    }
    end_case2(runner).await;
}

/// The drain, the end checks and the close of the hub and the store.
async fn end_case2(mut runner: Runner2) {
    runner.drain().await;
    runner.check_end().await;
    {
        use sqlx::Connection;
        let Runner2 { h, raw, .. } = runner;
        raw.close().await.unwrap();
        h.close().await;
    }
}

proptest! {
    #![proptest_config(m2_config())]

    /// PRD 13 for M2 (issue #229): under the moderator operations, the room
    /// lifecycle, the guardrails, time and crashes, `seq` has no gaps, each
    /// row follows the model, an idle agent with work and a free slot is
    /// always made to claim, and each delivery ends `done` or `failed`.
    #[test]
    fn m2_operations_keep_seq_the_deliveries_and_the_decisions_correct(case in case2()) {
        run_with_limit(&case.clone(), run_case2(case));
    }
}

/// The count of cases of the M3 test when `HUB_PROPERTY_CASES` is not set.
const M3_DEFAULT_CASES: u32 = 128;

fn m3_config() -> ProptestConfig {
    let base = config(M3_DEFAULT_CASES * M2_DIVISOR);
    ProptestConfig {
        cases: (base.cases / M2_DIVISOR).max(1),
        ..base
    }
}

proptest! {
    #![proptest_config(m3_config())]

    /// PRD 13 for M3 (issue #286): the M2 operations interleaved with the
    /// requests and their answers, closes and revokes, Stop turn, the
    /// compaction step, the Edit, the handoff, the adoption and Start
    /// fresh, each with crashes between the steps. `seq` has no gaps, each
    /// delivery ends `done` or `failed`, and the supervisor tables follow
    /// the model (`check_m3`).
    #[test]
    fn m3_operations_keep_the_approvals_the_sessions_and_the_deliveries_correct(
        case in case3()
    ) {
        run_with_limit(&case.clone(), run_case3(case));
    }
}

/// The count of cases of the M4 test when `HUB_PROPERTY_CASES` is not set.
const M4_DEFAULT_CASES: u32 = 128;

fn m4_config() -> ProptestConfig {
    let base = config(M4_DEFAULT_CASES * M2_DIVISOR);
    ProptestConfig {
        cases: (base.cases / M2_DIVISOR).max(1),
        ..base
    }
}

proptest! {
    #![proptest_config(m4_config())]

    /// PRD 13 for M4 (issue #331; `docs/design-m4.md`, section 15): the M2
    /// and M3 operations interleaved with urgent posts, urgent claims and
    /// each end of a steer (taken, cancelled, held, a late held turn that
    /// ends interrupted, an exit, Stop turn), crashes with open steers, and
    /// Delete room. `seq` has no gaps, each delivery ends `done` or
    /// `failed`, an urgent delivery is in at most one batch, and a deleted
    /// room leaves no row and takes no later command.
    #[test]
    fn m4_operations_keep_the_steers_the_deliveries_and_the_deleted_room_correct(
        case in case4()
    ) {
        run_with_limit(&case.clone(), run_case4(case));
    }
}

/// #331: an urgent post into a running turn, a steer that the turn takes,
/// one that the CLI holds, one that it cancels, Stop turn with an open
/// steer, then a crash with an open steer, then the delete of the room and a
/// command after it. Each step is in the checks of the M4 test.
#[test]
fn a_fixed_m4_case_runs_each_end_of_a_steer_and_the_delete() {
    let mut ops = Vec::new();
    for end in 0..6 {
        ops.push(Op2::SteerTurn {
            agent: 0,
            normal: end % 2 == 0,
            end,
            then: SteerThen::Nothing,
        });
    }
    ops.push(Op2::SteerTurn {
        agent: 1,
        normal: true,
        end: 3,
        then: SteerThen::Nothing,
    });
    // Steers that stay open: Stop turn, then a pause, meet them.
    ops.push(Op2::SteerTurn {
        agent: 0,
        normal: false,
        end: STEER_TURN_OPEN,
        then: SteerThen::StopTurn,
    });
    ops.push(Op2::SteerTurn {
        agent: 1,
        normal: true,
        end: STEER_TURN_OPEN + 1,
        then: SteerThen::Room(RoomAction::Pause),
    });
    ops.push(Op2::Room(RoomAction::Resume));
    // A steer that stays open over a crash.
    ops.push(Op2::Send {
        from: None,
        to: vec![To::Agent(1)],
        fyi: false,
        reply_to: None,
        repeat: false,
    });
    ops.push(Op2::Claim {
        agent: 1,
        start: true,
    });
    ops.push(Op2::Urgent {
        from: None,
        to: vec![To::All],
        fyi: false,
        reply_to: None,
    });
    ops.push(Op2::UrgentClaim { agent: 0 });
    ops.push(Op2::Crash);
    // The refusals of an urgent post.
    ops.push(Op2::Urgent {
        from: Some(1),
        to: vec![To::Agent(0)],
        fyi: false,
        reply_to: None,
    });
    ops.push(Op2::Urgent {
        from: None,
        to: vec![To::Agent(0)],
        fyi: true,
        reply_to: None,
    });
    ops.push(Op2::Urgent {
        from: None,
        to: vec![To::Human],
        fyi: false,
        reply_to: None,
    });
    ops.push(Op2::Room(RoomAction::Pause));
    ops.push(Op2::Urgent {
        from: None,
        to: vec![To::Agent(0)],
        fyi: false,
        reply_to: None,
    });
    ops.push(Op2::Delete { close: false });
    ops.push(Op2::Delete { close: true });
    ops.push(Op2::Send {
        from: None,
        to: vec![To::Agent(0)],
        fyi: false,
        reply_to: None,
        repeat: false,
    });
    ops.push(Op2::Crash);
    ops.push(Op2::Delete { close: true });
    let case = Case2 {
        agents: 2,
        moderator: None,
        settings: no_limits(),
        ops,
    };
    run_with_limit(&case.clone(), run_case4(case));
}

/// Settings with no limit that a case can reach.
fn no_limits() -> SettingsPick {
    SettingsPick {
        depth_cap: 3,
        turns: 3,
        concurrent: 3,
        budget: 0,
        duplicate: false,
        short_timeout: false,
    }
}

fn human_send_to_nobody() -> Op2 {
    Op2::Send {
        from: None,
        to: Vec::new(),
        fyi: false,
        reply_to: None,
        repeat: false,
    }
}

fn human_dismiss_of_message_1() -> Op2 {
    Op2::Decide {
        by: Caller::Human,
        pick: 0,
        undecided: true,
        route: None,
        note: false,
    }
}

/// A `needs_routing` delivery that is `in_turn` when its message is decided
/// never goes back to `pending` and never fails: a retry (also a re-flagged
/// row), a crash and a remove close it (`docs/design-m2.md`, section 5.4;
/// review of PR #261). The random cases seldom make these sequences.
#[test]
fn a_decision_during_the_turn_of_the_moderator_closes_its_row() {
    let retry = |agent| Op2::Finish {
        agent,
        outcome: Outcome::CountedRetry,
        picks: vec![0],
    };
    let cases = [
        // The sequence of the review: a re-flagged row is `in_turn` at the
        // decision, then the turn ends with a retry.
        vec![
            human_send_to_nobody(),
            Op2::Turn {
                agent: 0,
                to: Vec::new(),
                outcome: Outcome::Done,
                decide: None,
            },
            Op2::Send {
                from: Some(1),
                to: vec![To::Agent(0)],
                fyi: false,
                reply_to: None,
                repeat: false,
            },
            Op2::Claim {
                agent: 0,
                start: true,
            },
            human_dismiss_of_message_1(),
            retry(0),
        ],
        // A retry, then a remove of the moderator.
        vec![
            human_send_to_nobody(),
            Op2::Claim {
                agent: 0,
                start: true,
            },
            human_dismiss_of_message_1(),
            retry(0),
            Op2::Remove { agent: 0 },
        ],
        // A remove of the moderator while its row is `in_turn`, then the
        // retry of the stop.
        vec![
            human_send_to_nobody(),
            Op2::Claim {
                agent: 0,
                start: true,
            },
            human_dismiss_of_message_1(),
            Op2::Remove { agent: 0 },
            retry(0),
        ],
        // A crash after the decision.
        vec![
            human_send_to_nobody(),
            Op2::Claim {
                agent: 0,
                start: true,
            },
            human_dismiss_of_message_1(),
            Op2::Crash,
        ],
        // The moderator decides in its own turn, and the turn fails.
        vec![
            human_send_to_nobody(),
            Op2::Turn {
                agent: 0,
                to: Vec::new(),
                outcome: Outcome::UncountedRetry,
                decide: Some((0, Some(vec![To::Agent(1)]))),
            },
        ],
    ];
    for ops in cases {
        let case = Case2 {
            agents: 2,
            moderator: Some(0),
            settings: no_limits(),
            ops,
        };
        run_with_limit(&case.clone(), run_case2(case));
    }
}

/// A crash between the two writes of a command (issue #262; review of PR
/// #261, P3-4). The random cases make each of these, but seldom with the
/// rows that the second write changes.
#[test]
fn a_crash_between_the_two_writes_of_a_command_loses_nothing() {
    let cases = [
        // The decision commits; `close_decided` of the `pending` row of the
        // moderator does not. `recover` closes the row.
        vec![
            human_send_to_nobody(),
            Op2::Split(Split::Decide {
                pick: 0,
                route: Some(vec![To::Agent(1)]),
            }),
        ],
        // The same for the re-flagged row and a reply of the human.
        vec![
            human_send_to_nobody(),
            Op2::Turn {
                agent: 0,
                to: Vec::new(),
                outcome: Outcome::Done,
                decide: None,
            },
            Op2::Split(Split::Reply {
                pick: 0,
                to: vec![To::Agent(1)],
            }),
        ],
        // The remove of the moderator commits; the escalation does not. The
        // restart escalates at once.
        vec![human_send_to_nobody(), Op2::Split(Split::RemoveModerator)],
        // The proposal message commits; the proposal does not. The
        // moderator proposes again.
        vec![
            Op2::Split(Split::ProposeClose),
            Op2::ProposeClose {
                by: Caller::Moderator,
            },
        ],
    ];
    for ops in cases {
        let case = Case2 {
            agents: 2,
            moderator: Some(0),
            settings: no_limits(),
            ops,
        };
        run_with_limit(&case.clone(), run_case2(case));
    }
}

/// The duplicate check and the turn rate apply after large steps of the
/// clock: the store stamps `created_at` and `started_at` with the clock of
/// the hub (issue #262; review of PR #261, P3-5).
#[test]
fn the_guardrails_apply_after_a_large_step_of_the_clock() {
    async fn rounds() {
        let case = Case2 {
            agents: 2,
            moderator: None,
            settings: SettingsPick {
                duplicate: true,
                // One turn for each agent in one hour.
                turns: 0,
                ..no_limits()
            },
            ops: Vec::new(),
        };
        let mut runner = Runner2::start(&case).await;
        let to = [To::Agent(0)];
        for round in 0..3 {
            runner.step = format!("round {round}");
            runner.advance(3_700 * SECOND).await;
            let before = runner.model.len();
            runner.send(Who::Human, &to, false, None, false).await;
            runner.send(Who::Human, &to, false, None, true).await;
            assert_eq!(
                runner.model.len(),
                before + 1,
                "round {round}: the second send is a duplicate"
            );
            let turn = Op2::Turn {
                agent: 0,
                to: Vec::new(),
                outcome: Outcome::Done,
                decide: None,
            };
            runner.run(0, &turn).await;
            assert_eq!(
                runner.model.pending_count(0),
                0,
                "round {round}: the turn took the deliveries"
            );
            runner.send(Who::Human, &to, false, None, false).await;
            runner.claim(0, true).await;
            assert!(
                runner.model.timer[0].is_some(),
                "round {round}: the turn rate holds a0"
            );
        }
        end_case2(runner).await;
    }
    run_with_limit(&"the guardrails after large steps", rounds());
}
