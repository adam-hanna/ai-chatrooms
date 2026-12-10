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
//! - The test adds three SQLite triggers to its temporary database. They make a
//!   write fail for a marked body, input ID or turn ID. Thus the test proves
//!   that a failed transaction changes nothing.
//!
//! The model in this file is an independent statement of the rules: PRD 7.1
//! (depth), PRD 7.2 (routing), PRD 7.4 and design 4.1 (the delivery lifecycle,
//! the attempts, the events and the wakes), and design 3.3 (`recover` and the
//! size limit of a claim). It does not call the code under test, and it
//! states the limits itself.
//!
//! No assertion depends on time, and no test sleeps. Each case is
//! deterministic for its list of operations. No wait of the test depends on a
//! correct hub: a wait for a hold also ends when the held command answers,
//! and a case that hangs anyway fails after `CASE_LIMIT` with its operations.
//! Set `PROPTEST_CASES` for a long run, for example
//! `PROPTEST_CASES=5000 pnpm --dir <worktree> test:rust -- --test hub_property`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::{Future, poll_fn};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::time::Duration;

use ai_chatrooms::events::{EventSink, UiEvent};
use ai_chatrooms::hub::{HubError, HubHandle, PostOrigin, SupervisorLink, TurnBatch, spawn_hub};
use ai_chatrooms::model::{
    ALL_MEMBERS, Delivery, DeliveryState, HUMAN_MEMBER_NAME, InputId, MemberId, MemberKind,
    Message, MessageDraft, MessageKind, NewAgent, NewRoom, PostReceipt, ProviderId, RoomId,
    RoomSettings, RoomState, RoutingState, Seq, TurnId,
};
use ai_chatrooms::store::{DATABASE_FILE, InputOutcome, RecoveryReport, Store, StoreError};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::FileFailurePersistence;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// The count of cases of the sequential test when `PROPTEST_CASES` is not set.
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

/// The proptest settings. `PROPTEST_CASES` replaces the default count.
fn config(default_cases: u32) -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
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
    /// A wake, with the `next_seq` of the room of the member at that moment.
    Wake { member: MemberId, next_seq: Seq },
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

    fn stop_member(&self, _member: MemberId, _end_session: bool) {}

    fn wake(&self, member: MemberId) {
        // Commit before delivery (PRD 5): a woken member finds a committed
        // pending delivery. The test also gets the `next_seq` of the room, so
        // that it can prove that the wake of a send came after its commit.
        let mut next_seq = 0;
        if let Some(store) = self.store() {
            let room = lock(&self.rooms).get(&member).cloned();
            let read = read_now(async {
                let Some(room) = room else {
                    return Ok::<_, StoreError>(None);
                };
                let counts = store.pending_counts(&room).await?;
                let room = store.room(&room).await?;
                Ok(Some((
                    counts.iter().any(|(id, count)| *id == member && *count > 0),
                    room.map_or(0, |room| room.next_seq),
                )))
            });
            match read {
                Ok(Some((pending, seq))) => {
                    next_seq = seq;
                    if !pending {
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
        });
        self.hold(HoldAt::Wake);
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

async fn install_fault_triggers(path: &Path) {
    use sqlx::Connection;
    use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

    let options = SqliteConnectOptions::new().filename(path);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    for sql in FAULT_TRIGGERS {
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
        let (hub, task) = spawn_hub(writer, store, link, events);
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
}

impl Harness {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        std::fs::write(&path, template().await).unwrap();
        let store = Store::open(&path).await.unwrap();
        let rec = Arc::new(Recorder::default());
        let (hub, task, report) = launch(&store, &rec, None).await;
        assert_eq!(report, RecoveryReport::default());
        Self {
            dir,
            path,
            store: Some(store),
            hub,
            task: Some(task),
            rec,
        }
    }

    fn store(&self) -> &Store {
        self.store.as_ref().unwrap()
    }

    /// Makes a room with these agents. Returns the room, the human and the
    /// agents in the order of `agents`.
    async fn room(&self, name: &str, agents: &[String]) -> (RoomId, MemberId, Vec<MemberId>) {
        let spec = NewRoom {
            name: name.to_owned(),
            brief: String::new(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            agents: agents
                .iter()
                .map(|agent| NewAgent {
                    name: agent.clone(),
                    role: "worker".to_owned(),
                    provider: ProviderId::from("test-provider"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    is_moderator: false,
                    worktree: false,
                })
                .collect(),
            base_branch: None,
            // The model of M1 has no limit of concurrent turns (PRD 7.5):
            // the limit is over the count of agents, so it never holds a
            // claim. #229 adds the M2 guardrails to the model.
            settings: RoomSettings {
                concurrent_turns: 16,
                ..RoomSettings::default()
            },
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
        let task = self.task.take().unwrap();
        task.abort();
        let joined = task.await;
        assert!(
            joined.as_ref().is_err_and(|error| error.is_cancelled()),
            "the abort stopped the hub: {joined:?}"
        );
        self.restart(room_state).await
    }

    /// The hub task is gone. Drop the store, open the same file again, run
    /// `recover` and start a new hub.
    async fn restart(&mut self, room_state: Option<(RoomId, RoomState)>) -> RecoveryReport {
        *lock(&self.rec.store) = None;
        drop(self.store.take());
        let store = Store::open(&self.path).await.unwrap();
        let (hub, task, report) = launch(&store, &self.rec, room_state).await;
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
                Seen::Wake { member, next_seq } => {
                    effects.wakes.push(member);
                    effects.wake_next_seqs.push(next_seq);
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
        let batch = self
            .h
            .hub
            .claim_deliveries(self.agents[agent].clone(), InputId::from(input.as_str()))
            .await
            .unwrap_or_else(|error| panic!("{}: the claim failed: {error:?}", self.step))
            .into_batch();
        self.check_batch(agent, batch.as_ref());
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

    /// The batch holds each pending delivery of the agent, in `seq` order.
    fn check_batch(&self, agent: usize, batch: Option<&TurnBatch>) {
        let expected = self.model.claimable(agent);
        let Some(batch) = batch else {
            assert!(
                expected.is_empty(),
                "{}: the claim answered None, the model has pending {expected:?}",
                self.step
            );
            return;
        };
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
