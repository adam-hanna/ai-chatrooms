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
//!   that makes the second write of the close proposal fail, and then crashes
//!   the hub (`SPLIT_TRIGGERS`).
//!
//! Each room of each test has a moderator (`docs/design-m5.md`, section 13):
//! the gate is always on. A message of an agent for another agent waits at
//! the gate, and only a gate decision or Continue of the human delivers it.
//!
//! The models in this file are an independent statement of the rules. They
//! do not call the code under test, and they state the limits themselves.
//! They have three parts:
//!
//! - **The gate model** (`GateModel`, section "The gate model"): the one
//!   model of the gate in this file (`docs/design-m5.md`, section 19.1). It
//!   holds the messages, the deliveries and the gate decisions of one room.
//!   It states the routing rules of section 4.1, the gate delivery of
//!   section 4.3 (the re-flag and the change to `needs_human` in the step of
//!   the finish, of `recover` and of the time limit), the gate decision of
//!   section 5.3 with its checks in their order and its decision notice
//!   (section 5.4), Continue of section 16, and the claim of the moderator
//!   of section 5.2. `check_gate_rows` checks the invariants of section 19.1
//!   on the rows of the database. Each other model uses the gate model.
//! - **The M1 model** (`Model`): PRD 7.1 (depth), PRD 7.4 and design 4.1
//!   (the delivery lifecycle, the attempts, the events and the wakes), and
//!   design 3.3 (`recover` and the size limit of a claim). The runner plays
//!   the moderator: it allows each gate item of a claim of the moderator.
//! - **The M2 model** (`Model2`, at the end of the file): the operations of
//!   M2 (`docs/design-m2.md`, section 12; issue #229): the gate decisions of
//!   the moderator and of the human, the room lifecycle, the guardrails and
//!   the time limit of the gate on a manual clock. Its header gives its
//!   checks.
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
//! The M5 test (`docs/design-m5.md`, section 19.1; issue 5.2) uses the same
//! model and the same runner, and adds the operations of the gate: gated
//! sends and bursts over the claim cap, the turns of the moderator with each
//! decision (also decisions of the human in the same turn), two turns with
//! no decision, Continue under the order rule, the set and the replace of
//! the moderator with the calls of the session that was replaced, rooms of
//! an earlier version (no moderator, or a moderator of M2 that the hub
//! replaces at its first start), and a write that fails inside each
//! transaction of the gate (`SPLIT_TRIGGERS`). The header of "M5 (issue
//! 5.2)" gives its checks. Do not add a second model of the gate.
//!
//! No assertion depends on time, and no test sleeps. Each case is
//! deterministic for its list of operations: each test gives the hub and
//! the store one manual clock (#546: also the M1 test and the concurrent
//! test, so that a sleep of the computer cannot end a time limit). No wait
//! of the test
//! depends on a correct hub: a wait for a hold also ends when the held
//! command answers, and a case that hangs anyway fails after `CASE_LIMIT`
//! with its operations. Set `HUB_PROPERTY_CASES` for a long run, for example
//! `HUB_PROPERTY_CASES=5000 pnpm --dir <worktree> test:rust --test hub_property`:
//! the sequential M1 test runs that count, and the concurrent test, the M2
//! test, the M3 test, the M4 test and the M5 test each run a quarter of it.
//! `PROPTEST_CASES` also works, but proptest applies it after this file, so
//! each test then runs exactly that count.

mod common;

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
    Addressee, Claim, Cut, HubError, HubHandle, HubOptions, ItemRouting, PostOrigin, RosterEntry,
    SupervisorLink, TurnBatch, spawn_hub_with,
};
use ai_chatrooms::model::{
    ALL_MEMBERS, AdoptSession, ApprovalId, ApprovalState, CatchUp, CatchUpKind, CompactionCause,
    ContextPolicy, ContextRevs, ContextTrigger, DecisionAction, DecisionDraft, Delivery,
    DeliveryState, HUMAN_MEMBER_NAME, Hold, HoldReason, InputId, MemberId, MemberKind, MemberState,
    MemberStatus, Message, MessageDraft, MessageKind, ModeratorSettings, NewAgent, NewApproval,
    NewMember, NewModerator, NewRoom, NewRule, PauseReason, PermissionId, PostReceipt, ProviderId,
    RestartReason, RoomAction, RoomEventKind, RoomId, RoomPatch, RoomSettings, RoomState, Route,
    RoutingState, Seq, SessionId, SessionOrigin, SessionRowId, TurnId, TurnTrigger, UnixMillis,
    WaitReason,
};
use ai_chatrooms::store::{
    DATABASE_FILE, InputOutcome, NewMessage, NewTurn, RecoveryReport, Store, StoreError,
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
    /// `MessageAppended`, with the routing state that it shows.
    Appended {
        room: RoomId,
        seq: Seq,
        failed_for: BTreeSet<MemberId>,
        routing: RoutingState,
    },
    /// M5: `room://event` of a room event of the gate (`RoutingEscalated`,
    /// `Continued`). The hook checked that the store holds the row.
    GateEvent { room: RoomId, event: GateEvent },
    /// `MemberChanged`, with its pending count.
    Pending { member: MemberId, count: u32 },
    /// A wake, with what the store holds at that moment: the `next_seq` of
    /// the room of the member, the pending count of the member, the count
    /// of decision rows of the room and the count of its messages in
    /// `needs_human`.
    Wake {
        member: MemberId,
        next_seq: Seq,
        pending: u32,
        decisions: usize,
        needs_human: u32,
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
        let (mut next_seq, mut pending, mut decisions, mut needs_human) = (0, 0, 0, 0);
        if let Some(store) = self.store() {
            let room = lock(&self.rooms).get(&member).cloned();
            let read = read_now(async {
                let Some(room) = room else {
                    return Ok::<_, StoreError>(None);
                };
                let counts = store.pending_counts(&room).await?;
                let decisions = store.decisions(&room, 1, Seq::MAX).await?.len();
                let human = store.needs_human_count(&room).await?;
                let room = store.room(&room).await?;
                Ok(Some((
                    counts
                        .iter()
                        .find(|(id, _)| *id == member)
                        .map_or(0, |(_, count)| *count),
                    room.map_or(0, |room| room.next_seq),
                    decisions,
                    human,
                )))
            });
            match read {
                Ok(Some((count, seq, decided, human))) => {
                    (next_seq, pending, decisions, needs_human) = (seq, count, decided, human);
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
            needs_human,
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
                            // A later event of the same operation can show a
                            // newer state (a failed gate delivery, then its
                            // message in `needs_human`): the runners check
                            // the last event of each message.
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
                    routing: view.routing_state,
                });
            }
            UiEvent::RoomEvent(view) => {
                let seq = match &view.kind {
                    RoomEventKind::RoutingEscalated { seq } | RoomEventKind::Continued { seq } => {
                        *seq
                    }
                    _ => return,
                };
                let event = GateEvent::of(view.kind.type_str(), seq).unwrap();
                // Commit before the event: the store holds the row of the
                // event, with its kind.
                if let Some(store) = self.store() {
                    let read = read_now(store.room_events(&view.room_id, Some(view.id - 1), 1));
                    match read {
                        Ok(rows) => {
                            if !rows
                                .first()
                                .is_some_and(|row| row.id == view.id && row.kind == view.kind)
                            {
                                self.problem(format!(
                                    "room://event {} ({:?}) came, but the store has {rows:?}",
                                    view.id, view.kind
                                ));
                            }
                        }
                        Err(error) => self.problem(format!(
                            "room://event {}: the store read failed: {error}",
                            view.id
                        )),
                    }
                }
                lock(&self.seen).push(Seen::GateEvent {
                    room: view.room_id,
                    event,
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

/// The M2 test: a trigger that makes the second write of a command with two
/// writes fail while a flag of `test_split` is set (issue #262). The test then
/// crashes the hub. The database then holds the first write without the
/// second, as a crash between the two commits does. It is not an exact copy:
/// the hub can make its best-effort writes after the failed write (for
/// example a room event), which a real crash can lose. `close_proposal`
/// fails the proposal after its message (section 5.8).
///
/// M5 removed the other two: a gate decision closes the gate deliveries of
/// its message in its own transaction, and the hub refuses the remove of the
/// moderator (`docs/design-m5.md`, sections 5.3 and 13.4).
///
/// Issue 5.2 adds a write that fails inside each transaction of the gate
/// (section 19.1, `CrashIn…`). A failed write rolls back its transaction,
/// so after the crash the store must hold each row as before the command:
///
/// - `decide`: the change of the decided message to `routed` or `dismissed`
///   (`decide_gate` and Continue), after the decision row, the decision
///   notice and the deliveries.
/// - `needs_human`: the change of a message to `needs_human`: in
///   `finish_inputs` after the change of its gate delivery, and at the time
///   limit (`escalate`).
/// - `set_moderator`: the room event of `set_moderator` (`ModeratorSet` or
///   `EarlierModeratorReplaced`), its last write.
/// - `convert`: the change of an undecided message of the human to a normal
///   message (section 13.8).
const SPLIT_TRIGGERS: [&str; 6] = [
    "CREATE TABLE test_split (name TEXT PRIMARY KEY)",
    "CREATE TRIGGER test_split_close_proposal BEFORE UPDATE OF close_proposal_seq ON rooms \
     WHEN NEW.close_proposal_seq IS NOT NULL \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'close_proposal') \
     BEGIN SELECT RAISE(ABORT, 'test split: close_proposal'); END",
    "CREATE TRIGGER test_split_decide BEFORE UPDATE OF routing_state ON messages \
     WHEN NEW.routing_state IN ('routed', 'dismissed') \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'decide') \
     BEGIN SELECT RAISE(ABORT, 'test split: decide'); END",
    "CREATE TRIGGER test_split_needs_human BEFORE UPDATE OF routing_state ON messages \
     WHEN NEW.routing_state = 'needs_human' \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'needs_human') \
     BEGIN SELECT RAISE(ABORT, 'test split: needs_human'); END",
    "CREATE TRIGGER test_split_set_moderator BEFORE INSERT ON room_events \
     WHEN NEW.type IN ('moderator_set', 'earlier_moderator_replaced') \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'set_moderator') \
     BEGIN SELECT RAISE(ABORT, 'test split: set_moderator'); END",
    "CREATE TRIGGER test_split_convert BEFORE UPDATE OF routing_state ON messages \
     WHEN NEW.routing_state IN ('addressed', 'stored_only') \
       AND OLD.routing_state IN ('needs_routing', 'needs_human') \
       AND EXISTS (SELECT 1 FROM test_split WHERE name = 'convert') \
     BEGIN SELECT RAISE(ABORT, 'test split: convert'); END",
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
    clock: Arc<ManualClock>,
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
        let clock: Arc<dyn WallClock> = clock;
        let (hub, task) = spawn_hub_with(writer, store, link, events, HubOptions { clock });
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
    /// The wall clock of the hub and of the store. Only the test moves it
    /// (#546): no test of this file runs the hub on the system clock.
    clock: Arc<ManualClock>,
}

/// Opens the store with the clock of the hub: one time source for the rows
/// and the guardrails (issue #262).
async fn open_store(path: &Path, clock: &Arc<ManualClock>) -> Store {
    Store::open_with_clock(path, Arc::clone(clock) as Arc<dyn WallClock>)
        .await
        .unwrap()
}

/// A connection of the test to the database file, for the reads of the
/// checks.
async fn raw_connection(path: &Path) -> sqlx::SqliteConnection {
    use sqlx::Connection;
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
    sqlx::SqliteConnection::connect_with(&options)
        .await
        .unwrap()
}

impl Harness {
    /// The harness of the M1 test and of the concurrent test (#546): a
    /// manual clock that the test never moves. With the system clock, a
    /// sleep of the computer or a very slow machine passed the time limit of
    /// the gate (300 s), and the hub then set an item to `needs_human`, which
    /// the M1 model does not know. Now only the test moves the time.
    async fn open() -> Self {
        Self::open_with(Arc::new(ManualClock::new(SystemClock.now()))).await
    }

    async fn open_with(clock: Arc<ManualClock>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        std::fs::write(&path, template().await).unwrap();
        let store = open_store(&path, &clock).await;
        let rec = Arc::new(Recorder::default());
        let (hub, task, report) = launch(&store, &rec, None, Arc::clone(&clock)).await;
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

    /// Makes a room with these agents and the moderator `MODERATOR_NAME`.
    /// Returns the room, the human and the agents in the order of `agents`,
    /// then the moderator.
    async fn room(&self, name: &str, agents: &[String]) -> (RoomId, MemberId, Vec<MemberId>) {
        // The model of M1 has no limit of concurrent turns, no depth cap and
        // no waiting limit (PRD 7.5, `docs/design-m5.md`, section 5.1): the
        // limits are over what a case can reach, so they never hold a claim,
        // cap a message or refuse a send. The M2 test models them.
        let settings = RoomSettings {
            concurrent_turns: Some(16),
            depth_cap: Some(100),
            waiting_per_agent: Some(50),
            ..RoomSettings::default()
        };
        self.room_with(name, agents, settings).await
    }

    /// Makes a room with these agents, the moderator `MODERATOR_NAME` and
    /// these settings. Returns the room, the human and the agents in the
    /// order of `agents`, then the moderator.
    async fn room_with(
        &self,
        name: &str,
        agents: &[String],
        settings: RoomSettings,
    ) -> (RoomId, MemberId, Vec<MemberId>) {
        let spec = NewRoom {
            full_auto: false,
            name: name.to_owned(),
            brief: String::new(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            agents: agents
                .iter()
                .map(|agent| NewAgent {
                    about: String::new(),
                    name: agent.clone(),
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
                })
                .collect(),
            base_branch: None,
            settings,
            // M5 (`docs/design-m5.md`, section 13): each room has a
            // moderator.
            moderator: Some(NewModerator {
                name: MODERATOR_NAME.to_owned(),
                settings: ModeratorSettings {
                    about: String::new(),
                    provider: ProviderId::from("test-provider"),
                    model: None,
                    effort: None,
                    prompt: String::new(),
                    context_policy: None,
                    compact_threshold: None,
                },
            }),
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
            .chain(std::iter::once(&MODERATOR_NAME.to_owned()))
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

    /// M5 (issue 5.2): writes a room of an earlier version with these
    /// agents and these settings, with the store API of a second store on
    /// the same file (`tests/common/earlier.rs`). With `moderator` the room
    /// has the moderator of M2 `MODERATOR_NAME` as its last agent. The hub
    /// does not know the room until its next start. Returns the room, the
    /// human and the agents in the order of `agents`, then the moderator.
    async fn earlier_room(
        &self,
        name: &str,
        agents: &[String],
        settings: RoomSettings,
        moderator: bool,
    ) -> (RoomId, MemberId, Vec<MemberId>) {
        let agent = |name: &str, is_moderator: bool| NewAgent {
            about: String::new(),
            name: name.to_owned(),
            role: if is_moderator { "moderator" } else { "worker" }.to_owned(),
            provider: ProviderId::from("test-provider"),
            model: None,
            effort: None,
            prompt: String::new(),
            is_moderator,
            worktree: false,
            permission_preset: ai_chatrooms::model::PermissionPreset::FullAuto,
            context_policy: None,
            compact_threshold: None,
        };
        let mut spec_agents: Vec<NewAgent> = agents.iter().map(|name| agent(name, false)).collect();
        if moderator {
            spec_agents.push(agent(MODERATOR_NAME, true));
        }
        let spec = NewRoom {
            full_auto: false,
            name: name.to_owned(),
            brief: String::new(),
            repo_path: self.dir.path().to_str().unwrap().to_owned(),
            agents: spec_agents,
            base_branch: None,
            settings,
            moderator: None,
        };
        let store = open_store(&self.path, &self.clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        let now = self.clock.now();
        let room = common::earlier::earlier_room(&mut writer, spec, now)
            .await
            .id;
        drop(writer);
        store.close().await;
        let members = self.store().members(&room).await.unwrap();
        let human = members
            .iter()
            .find(|member| member.kind == MemberKind::Human)
            .unwrap()
            .id
            .clone();
        let ids: Vec<MemberId> = agents
            .iter()
            .map(String::as_str)
            .chain(moderator.then_some(MODERATOR_NAME))
            .map(|agent| {
                members
                    .iter()
                    .find(|member| member.name == agent)
                    .unwrap()
                    .id
                    .clone()
            })
            .collect();
        lock(&self.rec.rooms).extend(ids.iter().map(|id| (id.clone(), room.clone())));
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
        let store = open_store(&self.path, &self.clock).await;
        let (hub, task, report) =
            launch(&store, &self.rec, room_state, Arc::clone(&self.clock)).await;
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
    /// No name: rule 4 sends the message to the moderator.
    Nobody,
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

/// One operation. An agent index is taken modulo the count of agents. The
/// moderator is the last agent: an operation of the moderator is an
/// operation of its turn, and the runner plays its decisions.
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
    /// A claim of the moderator decides the gate items of the batch when
    /// `decide`. Else its turn ends with no decision: the re-flag, and
    /// later `needs_human` (`docs/design-m5.md`, section 4.3).
    Claim {
        agent: usize,
        decide: bool,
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
        1 => Just(Targets::Nobody),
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
        5 => (agent(), proptest::bool::weighted(0.7))
            .prop_map(|(agent, decide)| Op::Claim { agent, decide }),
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

// ===== The gate model (`docs/design-m5.md`, sections 4, 5 and 16) =====
//
// The one model of the gate in this file (section 19.1). Each test of the
// file uses it: the M1 model, the concurrent test and the M2 model with its
// M3 and M4 operations. It holds the messages, the deliveries, the gate
// decisions and the room events of the gate of one room, and it states each
// rule without the code under test:
//
// - `route`: the rules 2 to 7 of section 4.1. Rule 1 (a closed room) is a
//   check of the caller.
// - `check_gated_post`: the waiting limit and the refused resend of section
//   5.1, for a message of rule 6 or rule 7.
// - `claimable`: the claim of section 5.2. A gate delivery counts at most
//   `GATE_PREVIEW` bytes, and the claim takes the first `MAX_GATE_ITEMS`
//   gate deliveries.
// - `finish` and `recover`: the gate delivery of section 4.3. The re-flag,
//   and the change to `needs_human` with the room event `RoutingEscalated`
//   at the second `Done`, at the last attempt and in `recover`, each in the
//   step that changes the delivery.
// - `escalate`: the change to `needs_human` at the time limit.
// - `decide`: the gate decision of section 5.3, with its checks in their
//   order (`decide_checks`), the order rule, and the decision notice of
//   section 5.4.
// - `continue_capped`: Continue of section 16. A gated message that names an
//   active agent gets the decision `allow` of the human.
// - `remove`: the remove of an agent. The moderator stays
//   (`ModeratorRequired`).
//
// `check_gate_rows` checks the invariants of section 19.1 on the rows that a
// connection of the test reads. It reads no model, so that a wrong model
// cannot hide a broken rule.
//
// - `set_moderator`: the gate part of `SetModerator` (sections 10.2 and
//   13.4): an add or a replace, and the gate delivery of each waiting
//   message. A replaced session (`replaced`) gets the paths of section 10.2
//   in `finish`, `recover` and `decide_checks`.
// - `convert_human`: section 13.8, an undecided message of the human of an
//   earlier version becomes a normal message.

/// Section 5.2: the claim of the moderator shows at most this many bytes of
/// the body of a gate item, and counts only these bytes in `CLAIM_LIMIT`.
const GATE_PREVIEW: usize = 4 * 1024;
/// Section 5.2: one claim of the moderator takes at most this many gate
/// deliveries.
const MAX_GATE_ITEMS: usize = 10;
/// Section 5.1: a message that the gate refused blocks the same body to the
/// same members for this time, in milliseconds.
const REFUSED_WINDOW: UnixMillis = 3_600_000;
/// Section 5.3, check 8: the reason of a decision has at most this many
/// characters.
const REASON_LIMIT: usize = 280;
/// The name of the moderator of each room of the tests.
const MODERATOR_NAME: &str = "lead";

/// A member of the room of a test: the human, or an agent by its index. The
/// moderator is an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    Human,
    Agent(usize),
}

/// A name in a `to` or in a redirect. An agent index is taken modulo the
/// count of agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    Agent(usize),
    Human,
    All,
}

/// A gate decision of an operation. `reason`: the decider gives a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Allow,
    Redirect { to: Vec<To>, reason: bool },
    Refuse { reason: bool },
}

/// One delivery row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GateDel {
    state: DeliveryState,
    attempts: u32,
    input: Option<String>,
    turn: Option<String>,
    /// A gate delivery: the moderator gets the message as a gate item.
    needs_routing: bool,
    reflagged: bool,
    routed_by: Option<Who>,
    route_note: Option<String>,
}

impl GateDel {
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

/// One row of `routing_decisions`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GateDecision {
    by: Who,
    action: DecisionAction,
    /// The targets of an allow or a redirect, in order.
    to: Vec<Who>,
    note: Option<String>,
    /// The `seq` of the decision notice of a redirect or a refusal.
    notice: Option<Seq>,
    /// `decided_at`: the time of the clock of the store.
    at: UnixMillis,
}

/// One message row.
#[derive(Debug, Clone)]
struct GateMsg {
    from: Who,
    /// The `to` of the row, in order: the names of the draft in the order of
    /// their first occurrence, with no sender, and `all` expanded to the
    /// active agents in roster order.
    to: Vec<Who>,
    kind: MessageKind,
    body: String,
    reply_to: Option<Seq>,
    depth: u32,
    routing: RoutingState,
    /// The time of the clock of the store at the commit. The M1 test does
    /// not read it.
    created_at: UnixMillis,
    decision: Option<GateDecision>,
    /// M4 (#331): `messages.urgent`.
    urgent: bool,
}

/// A room event of the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum GateEvent {
    Escalated(Seq),
    Continued(Seq),
}

impl GateEvent {
    fn of(kind: &str, seq: Seq) -> Option<Self> {
        match kind {
            "routing_escalated" => Some(Self::Escalated(seq)),
            "continued" => Some(Self::Continued(seq)),
            _ => None,
        }
    }
}

/// What a finish changed (section 4.3).
#[derive(Debug, Default)]
struct Finished {
    /// The `seq` of each delivery of the inputs, in `seq` order.
    named: Vec<Seq>,
    /// The deliveries that became `failed`.
    failed: Vec<Seq>,
    /// The messages that went to `needs_human`.
    escalated: Vec<Seq>,
    /// A delivery of the inputs is `pending` and re-flagged after the finish.
    reflagged: bool,
}

/// What a gate decision changed (section 5.3).
#[derive(Debug)]
struct Decided {
    /// The agents that get the message, in the order of the targets.
    recipients: Vec<usize>,
    /// A redirect to the human.
    to_human: bool,
    /// The decision notice.
    notice: Option<Seq>,
    /// The notice has a delivery to the sender.
    notice_delivered: bool,
    /// A delivery of the message was `in_turn` before the decision.
    in_turn_before: bool,
}

/// What Continue changed (section 16).
#[derive(Debug)]
struct Continued {
    recipients: Vec<usize>,
    routing: RoutingState,
    /// The decision `allow` of the human.
    allowed: bool,
}

#[derive(Debug, Clone)]
struct GateModel {
    /// The count of agents, the moderator included.
    n: usize,
    /// The agent with `is_moderator`. Each room of the tests has one, and
    /// the hub refuses its remove.
    moderator: Option<usize>,
    removed: Vec<bool>,
    /// The session of the agent was replaced (section 10.2): its open session
    /// row has a lower `replace_count` than its member row. The M2 runner
    /// sets it from its own model of the two rows (`Runner2::sync_replaced`)
    /// after each replace and each change of a session row.
    replaced: Vec<bool>,
    /// Index `seq - 1`.
    messages: Vec<GateMsg>,
    deliveries: BTreeMap<(Seq, usize), GateDel>,
    /// The room events of the gate in the store, in the order of the writes.
    events: Vec<GateEvent>,
    /// The room events of the gate that the hub sends to the UI and that
    /// the test did not compare yet. `recover` writes events that the hub
    /// does not send.
    sent: Vec<GateEvent>,
}

impl GateModel {
    fn new(agents: usize, moderator: Option<usize>) -> Self {
        Self {
            n: agents,
            moderator,
            removed: vec![false; agents],
            replaced: vec![false; agents],
            messages: Vec::new(),
            deliveries: BTreeMap::new(),
            events: Vec::new(),
            sent: Vec::new(),
        }
    }

    /// A new agent of the room (an adopt).
    fn add_agent(&mut self) -> usize {
        self.n += 1;
        self.removed.push(false);
        self.replaced.push(false);
        self.n - 1
    }

    fn len(&self) -> Seq {
        Seq::try_from(self.messages.len()).unwrap()
    }

    fn next_seq(&self) -> Seq {
        self.len() + 1
    }

    fn msg(&self, seq: Seq) -> &GateMsg {
        &self.messages[usize::try_from(seq - 1).unwrap()]
    }

    fn msg_mut(&mut self, seq: Seq) -> &mut GateMsg {
        &mut self.messages[usize::try_from(seq - 1).unwrap()]
    }

    fn active_moderator(&self) -> Option<usize> {
        self.moderator.filter(|agent| !self.removed[*agent])
    }

    fn is_moderator(&self, who: Who) -> bool {
        matches!(who, Who::Agent(agent) if self.active_moderator() == Some(agent))
    }

    /// The active agents in roster order (`joined_seq`, then the order of
    /// the inserts). The index of an agent follows the same order: the
    /// agents of the new room, its moderator, then each added agent.
    fn active_agents(&self) -> Vec<usize> {
        (0..self.n).filter(|agent| !self.removed[*agent]).collect()
    }

    fn is_active(&self, who: Who) -> bool {
        match who {
            Who::Human => true,
            Who::Agent(agent) => !self.removed[agent],
        }
    }

    /// Section 4.2: `needs_routing` or `needs_human`, with no decision.
    fn is_undecided(&self, seq: Seq) -> bool {
        let message = self.msg(seq);
        message.decision.is_none()
            && matches!(
                message.routing,
                RoutingState::NeedsRouting | RoutingState::NeedsHuman
            )
    }

    /// The undecided messages of a sender, in `seq` order (`waiting_of`).
    fn waiting_of(&self, from: Who) -> Vec<Seq> {
        (1..=self.len())
            .filter(|seq| self.msg(*seq).from == from && self.is_undecided(*seq))
            .collect()
    }

    /// The pending count of an agent: each `pending` delivery, also a
    /// re-flagged one (section 5.5).
    fn pending_count(&self, agent: usize) -> u32 {
        let count = self
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::Pending
            })
            .count();
        u32::try_from(count).unwrap()
    }

    fn needs_human_count(&self) -> u32 {
        let count = self
            .messages
            .iter()
            .filter(|message| message.routing == RoutingState::NeedsHuman)
            .count();
        u32::try_from(count).unwrap()
    }

    fn decision_count(&self) -> usize {
        self.messages
            .iter()
            .filter(|message| message.decision.is_some())
            .count()
    }

    fn failed_for(&self, seq: Seq) -> BTreeSet<usize> {
        self.deliveries
            .range((seq, 0)..(seq + 1, 0))
            .filter(|(_, del)| del.state == DeliveryState::Failed)
            .map(|((_, recipient), _)| *recipient)
            .collect()
    }

    /// The `in_turn` deliveries of the agent: (`seq`, input ID), in `seq`
    /// order.
    fn in_turn(&self, agent: usize) -> Vec<(Seq, String)> {
        self.deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::InTurn
            })
            .map(|((seq, _), del)| (*seq, del.input.clone().unwrap_or_default()))
            .collect()
    }

    /// The members that `to` names, as the hub resolves the names of a
    /// draft: the sender left out, each one time at its first place, `all`
    /// expanded to the active agents. `Err`: the name of the error.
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
                    if matches!(from, Who::Agent(_)) && !self.is_moderator(from) {
                        return Err("AllNotAllowed".to_owned());
                    }
                    for agent in self.active_agents() {
                        add(Who::Agent(agent));
                    }
                }
                To::Human => add(Who::Human),
                To::Agent(index) => {
                    let agent = index % self.n;
                    if self.removed[agent] {
                        return Err("UnknownMember".to_owned());
                    }
                    add(Who::Agent(agent));
                }
            }
        }
        Ok(to)
    }

    /// The rules 2 to 7 of section 4.1. `named`: the active members that the
    /// message names, with no sender. Returns the routing state and the
    /// recipients. `Err`: the name of the error.
    fn route(
        &self,
        from: Who,
        named: &[Who],
        kind: MessageKind,
    ) -> Result<(RoutingState, Vec<usize>), String> {
        let moderator = self.active_moderator();
        let from_moderator = self.is_moderator(from);
        let agents = || -> Vec<usize> {
            let mut agents = Vec::new();
            for who in named {
                if let Who::Agent(agent) = who
                    && !agents.contains(agent)
                {
                    agents.push(*agent);
                }
            }
            agents
        };
        // Rule 2.
        if kind == MessageKind::Fyi || (from_moderator && named.is_empty()) {
            return Ok((RoutingState::StoredOnly, Vec::new()));
        }
        // Rules 3 and 4.
        if from == Who::Human || from_moderator {
            if !named.is_empty() {
                return Ok((RoutingState::Addressed, agents()));
            }
            return match moderator {
                Some(moderator) => Ok((RoutingState::Addressed, vec![moderator])),
                None => Err("NoRecipient".to_owned()),
            };
        }
        // Rule 5: the agent names only the moderator and the human.
        let names_an_agent = named
            .iter()
            .any(|who| matches!(who, Who::Agent(agent) if moderator != Some(*agent)));
        if !named.is_empty() && !names_an_agent {
            return Ok((RoutingState::Addressed, agents()));
        }
        // Rule 6, else rule 7.
        Ok(match moderator {
            Some(moderator) => (RoutingState::NeedsRouting, vec![moderator]),
            None => (RoutingState::NeedsHuman, Vec::new()),
        })
    }

    /// Section 5.1: the checks of a message of rule 6 or rule 7, in their
    /// order. The waiting limit, then the refused resend: the same body to
    /// the same set of members as a message of the sender that the gate
    /// refused at most `REFUSED_WINDOW` ago.
    fn check_gated_post(
        &self,
        from: Who,
        to: &[Who],
        body: &str,
        limit: Option<u32>,
        now: UnixMillis,
    ) -> Result<(), String> {
        // Issue #447: `None` is no limit.
        if limit.is_some_and(|limit| self.waiting_of(from).len() >= usize::try_from(limit).unwrap())
        {
            return Err("WaitingLimit".to_owned());
        }
        let wanted: BTreeSet<Who> = to.iter().copied().collect();
        let refused = (1..=self.len()).rev().find(|seq| {
            let message = self.msg(*seq);
            message.from == from
                && message.routing == RoutingState::Dismissed
                && message.decision.as_ref().is_some_and(|decision| {
                    decision.action == DecisionAction::Refuse
                        && decision.at >= now.saturating_sub(REFUSED_WINDOW)
                })
                && message.body == body
                && message.to.iter().copied().collect::<BTreeSet<Who>>() == wanted
        });
        match refused {
            Some(seq) => Err(format!("RefusedBefore({seq})")),
            None => Ok(()),
        }
    }

    /// The commit of a message with one delivery for each recipient. The
    /// delivery of a message in `needs_routing` is a gate delivery.
    fn commit(&mut self, message: GateMsg, recipients: &[usize]) -> Seq {
        let seq = self.next_seq();
        let gate = message.routing == RoutingState::NeedsRouting;
        for recipient in recipients {
            self.deliveries
                .insert((seq, *recipient), GateDel::new(gate));
        }
        self.messages.push(message);
        seq
    }

    /// What a claim of the agent takes (section 5.2, design 3.3): the
    /// `pending` deliveries in `seq` order. Only the first `MAX_GATE_ITEMS`
    /// gate deliveries are in the claim, and a gate delivery counts at most
    /// `GATE_PREVIEW` bytes. The claim takes the first delivery, then each
    /// next one while the sum of the bytes stays at or below `CLAIM_LIMIT`.
    fn claimable(&self, agent: usize) -> Vec<Seq> {
        let mut gate_items = 0;
        let mut total = 0;
        let mut seqs = Vec::new();
        for ((seq, recipient), del) in &self.deliveries {
            if *recipient != agent || del.state != DeliveryState::Pending {
                continue;
            }
            let mut bytes = self.msg(*seq).body.len();
            if del.needs_routing {
                gate_items += 1;
                if gate_items > MAX_GATE_ITEMS {
                    continue;
                }
                bytes = bytes.min(GATE_PREVIEW);
            }
            total += bytes;
            if !seqs.is_empty() && total > CLAIM_LIMIT {
                break;
            }
            seqs.push(*seq);
        }
        seqs
    }

    fn claim(&mut self, agent: usize, input: &str) -> Vec<Seq> {
        let seqs = self.claimable(agent);
        for seq in &seqs {
            let del = self.deliveries.get_mut(&(*seq, agent)).unwrap();
            del.state = DeliveryState::InTurn;
            del.input = Some(input.to_owned());
        }
        seqs
    }

    /// The routing label and the body of one item of a batch of the agent
    /// (sections 6.4 and 11.3).
    fn item(&self, agent: usize, seq: Seq, name: &dyn Fn(Who) -> String) -> (ItemRouting, &str) {
        let del = &self.deliveries[&(seq, agent)];
        let message = self.msg(seq);
        let mut body = message.body.as_str();
        let label = if del.needs_routing {
            let cut = (body.len() > GATE_PREVIEW).then(|| Cut {
                shown: body.floor_char_boundary(GATE_PREVIEW),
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
                        name: name(*who),
                        kind: match who {
                            Who::Human => MemberKind::Human,
                            Who::Agent(_) => MemberKind::Agent,
                        },
                        you: *who == Who::Agent(agent),
                        removed: !self.is_active(*who),
                    })
                    .collect(),
                depth: message.depth,
                cut,
            }
        } else if let Some(by) = del.routed_by {
            ItemRouting::RoutedBy {
                name: name(by),
                note: del.route_note.clone(),
            }
        } else {
            ItemRouting::Plain
        };
        (label, body)
    }

    /// A message to `needs_human` with the room event `RoutingEscalated`:
    /// only a message in `needs_routing` with no decision. `sent`: the hub
    /// sends the event to the UI.
    fn escalate(&mut self, seq: Seq, sent: bool) -> bool {
        let message = self.msg(seq);
        if message.routing != RoutingState::NeedsRouting || message.decision.is_some() {
            return false;
        }
        self.msg_mut(seq).routing = RoutingState::NeedsHuman;
        self.events.push(GateEvent::Escalated(seq));
        if sent {
            self.sent.push(GateEvent::Escalated(seq));
        }
        true
    }

    /// The end of a turn for these inputs of the agent: the table of section
    /// 4.3 for a gate delivery, and the M1 and M2 rules for a plain one. The
    /// change to `needs_human` is in the same step.
    fn finish(
        &mut self,
        agent: usize,
        inputs: &[String],
        outcome: Outcome,
        turn: Option<&str>,
    ) -> Finished {
        let removed = self.removed[agent];
        let replaced = self.replaced[agent] && !removed;
        let retry = outcome != Outcome::Done;
        let named: Vec<Seq> = self
            .in_turn(agent)
            .into_iter()
            .filter(|(_, input)| inputs.contains(input))
            .map(|(seq, _)| seq)
            .collect();
        let mut finished = Finished {
            named: named.clone(),
            ..Finished::default()
        };
        for seq in named {
            let decided = self.msg(seq).decision.is_some();
            let waits = matches!(
                self.msg(seq).routing,
                RoutingState::NeedsRouting | RoutingState::NeedsHuman
            );
            let del = self.deliveries.get_mut(&(seq, agent)).unwrap();
            let undecided = del.needs_routing && !decided && waits;
            let mut escalate = false;
            let done = |del: &mut GateDel| {
                del.state = DeliveryState::Done;
                del.turn = turn.map(str::to_owned);
            };
            let counted = |del: &mut GateDel| {
                del.attempts += 1;
                del.input = None;
                del.state = if del.attempts >= ATTEMPTS_TO_FAIL {
                    DeliveryState::Failed
                } else {
                    DeliveryState::Pending
                };
            };
            if del.needs_routing && decided {
                // A gate delivery of a decided message ends with no attempt.
                if retry {
                    del.state = DeliveryState::Done;
                    del.input = None;
                } else {
                    done(del);
                }
            } else if undecided && replaced {
                // Section 10.2: the new session gets the item as a new one.
                *del = GateDel::new(true);
            } else if undecided {
                match outcome {
                    _ if removed && retry => {
                        del.state = DeliveryState::Failed;
                        del.input = None;
                        escalate = true;
                    }
                    // The first turn with no decision: the re-flag.
                    Outcome::Done if !del.reflagged && !removed => {
                        del.state = DeliveryState::Pending;
                        del.reflagged = true;
                        del.input = None;
                        del.turn = None;
                    }
                    // The second turn with no decision: the human decides.
                    Outcome::Done => {
                        done(del);
                        escalate = true;
                    }
                    Outcome::CountedRetry => {
                        counted(del);
                        escalate = del.state == DeliveryState::Failed;
                    }
                    Outcome::UncountedRetry => {
                        del.state = DeliveryState::Pending;
                        del.input = None;
                    }
                }
            } else {
                match outcome {
                    _ if removed && retry => {
                        del.state = DeliveryState::Failed;
                        del.input = None;
                    }
                    Outcome::Done => done(del),
                    Outcome::CountedRetry => counted(del),
                    Outcome::UncountedRetry => {
                        del.state = DeliveryState::Pending;
                        del.input = None;
                    }
                }
            }
            if del.state == DeliveryState::Failed {
                finished.failed.push(seq);
            }
            if del.state == DeliveryState::Pending && del.reflagged {
                finished.reflagged = true;
            }
            if escalate && self.escalate(seq, true) {
                finished.escalated.push(seq);
            }
        }
        finished
    }

    /// `recover` (design 3.3, design-m2 4.2, section 4.3). Returns the report
    /// and the messages that went to `needs_human`. The hub sends no event
    /// for them.
    fn recover(&mut self) -> (RecoveryReport, Vec<Seq>) {
        let mut report = RecoveryReport::default();
        let mut escalated = Vec::new();
        let decided: BTreeSet<Seq> = (1..=self.len())
            .filter(|seq| self.msg(*seq).decision.is_some())
            .collect();
        let waits: BTreeSet<Seq> = (1..=self.len())
            .filter(|seq| {
                matches!(
                    self.msg(*seq).routing,
                    RoutingState::NeedsRouting | RoutingState::NeedsHuman
                )
            })
            .collect();
        let mut failed_gate = Vec::new();
        for ((seq, recipient), del) in &mut self.deliveries {
            let decided_gate = del.needs_routing && decided.contains(seq);
            if del.state == DeliveryState::Pending {
                // A gate delivery of a decided message gets no turn.
                if decided_gate {
                    del.state = DeliveryState::Done;
                }
                continue;
            }
            if del.state != DeliveryState::InTurn {
                continue;
            }
            del.input = None;
            if del.needs_routing
                && !decided_gate
                && waits.contains(seq)
                && self.replaced[*recipient]
                && !self.removed[*recipient]
            {
                *del = GateDel::new(true);
                report.reset_to_pending += 1;
            } else if decided_gate {
                del.state = DeliveryState::Done;
            } else if self.removed[*recipient] {
                del.state = DeliveryState::Failed;
                report.failed += 1;
            } else {
                del.attempts += 1;
                if del.attempts >= ATTEMPTS_TO_FAIL {
                    del.state = DeliveryState::Failed;
                    report.failed += 1;
                } else {
                    del.state = DeliveryState::Pending;
                    report.reset_to_pending += 1;
                }
            }
            if del.state == DeliveryState::Failed && del.needs_routing {
                failed_gate.push(*seq);
            }
        }
        for seq in failed_gate {
            if self.escalate(seq, false) {
                escalated.push(seq);
            }
        }
        (report, escalated)
    }

    /// The named agents of a message that are active now, without the sender
    /// and without `skip`, each one time in the order of `to` (section 5.3,
    /// check 9).
    fn allow_targets(&self, seq: Seq, skip: Option<usize>) -> Vec<usize> {
        let message = self.msg(seq);
        let mut targets = Vec::new();
        for who in &message.to {
            if let Who::Agent(agent) = *who
                && !self.removed[agent]
                && Who::Agent(agent) != message.from
                && skip != Some(agent)
                && !targets.contains(&agent)
            {
                targets.push(agent);
            }
        }
        targets
    }

    /// The checks of a gate decision, in the order of section 5.3. Returns
    /// the action, the targets and the reason. `reason`: the text of the
    /// caller. `closed`: the room is closed. `Err`: the name of the error.
    fn decide_checks(
        &self,
        by: Who,
        seq: Seq,
        choice: &Choice,
        reason: Option<&str>,
        closed: bool,
    ) -> Result<(DecisionAction, Vec<Who>, Option<String>), String> {
        // Section 10.2: a session that was replaced decides nothing. The hub
        // refuses it before each check of section 5.3.
        if matches!(by, Who::Agent(agent) if self.replaced[agent]) {
            return Err("SessionReplaced".to_owned());
        }
        // 1. The caller.
        if matches!(by, Who::Agent(agent) if self.removed[agent]) {
            return Err("MemberNotFound".to_owned());
        }
        // 2. The room.
        if closed {
            return Err("InvalidRoomState(closed)".to_owned());
        }
        // 3. The moderator or the human.
        if matches!(by, Who::Agent(_)) && !self.is_moderator(by) {
            return Err("NotModerator".to_owned());
        }
        // 4 to 6. The message, no decision, and it waits.
        if seq < 1 || seq > self.len() {
            return Err(format!("UnknownSeq({seq})"));
        }
        let message = self.msg(seq);
        if message.decision.is_some() {
            return Err(format!("AlreadyDecided({seq})"));
        }
        if !self.is_undecided(seq) || message.from == Who::Human {
            return Err(format!("NotUndecided({seq}, {})", message.routing));
        }
        // 7. The order rule.
        if let Some(earlier) = self
            .waiting_of(message.from)
            .into_iter()
            .find(|earlier| *earlier < seq)
        {
            return Err(format!("DecideEarlierFirst({seq}, {earlier})"));
        }
        // 8. The reason.
        let reason = match choice {
            Choice::Allow => None,
            Choice::Redirect { .. } | Choice::Refuse { .. } => {
                reason.filter(|text| !text.trim().is_empty())
            }
        };
        if reason.is_some_and(|text| text.chars().count() > REASON_LIMIT) {
            return Err("NoteTooLong".to_owned());
        }
        if by != Who::Human && reason.is_none() && *choice != Choice::Allow {
            return Err("ReasonRequired".to_owned());
        }
        // 9. The targets.
        let (action, targets) = match choice {
            Choice::Allow => {
                let skip = match by {
                    Who::Agent(agent) => Some(agent),
                    Who::Human => None,
                };
                let targets = self.allow_targets(seq, skip);
                if targets.is_empty() {
                    return Err(format!("NothingToAllow({seq})"));
                }
                (
                    DecisionAction::Allow,
                    targets.into_iter().map(Who::Agent).collect(),
                )
            }
            Choice::Redirect { to, .. } => {
                let mut targets: Vec<Who> = Vec::new();
                let mut add = |who: Who| {
                    if who != message.from && who != by && !targets.contains(&who) {
                        targets.push(who);
                    }
                };
                for name in to {
                    match *name {
                        To::All => {
                            for agent in self.active_agents() {
                                add(Who::Agent(agent));
                            }
                        }
                        To::Human => add(Who::Human),
                        To::Agent(index) => {
                            let agent = index % self.n;
                            if self.removed[agent] {
                                return Err("UnknownMember".to_owned());
                            }
                            add(Who::Agent(agent));
                        }
                    }
                }
                if targets.is_empty() {
                    return Err("NoRouteTarget".to_owned());
                }
                (DecisionAction::Redirect, targets)
            }
            Choice::Refuse { .. } => (DecisionAction::Refuse, Vec::new()),
        };
        Ok((action, targets, reason.map(str::to_owned)))
    }

    /// A gate decision (sections 5.3 and 5.4), in one step: the decision
    /// row, the decision notice of a redirect or a refusal with its delivery
    /// to the sender when the sender is an active agent, the deliveries of
    /// the targets (an earlier row of a target, such as the gate delivery of
    /// the moderator, becomes a new `pending` row), the new state, and each
    /// `pending` gate delivery of the message to `done`. The body of the
    /// notice is empty: the caller sets it from the store.
    fn decide(
        &mut self,
        by: Who,
        seq: Seq,
        choice: &Choice,
        reason: Option<&str>,
        closed: bool,
        now: UnixMillis,
    ) -> Result<Decided, String> {
        let (action, targets, reason) = self.decide_checks(by, seq, choice, reason, closed)?;
        let message = self.msg(seq).clone();
        let in_turn_before = self
            .deliveries
            .range((seq, 0)..(seq + 1, 0))
            .any(|(_, del)| del.state == DeliveryState::InTurn);
        let (notice, notice_delivered) = if action == DecisionAction::Allow {
            (None, false)
        } else {
            let delivered = matches!(message.from, Who::Agent(agent) if !self.removed[agent]);
            let recipients: Vec<usize> = match message.from {
                Who::Agent(agent) if delivered => vec![agent],
                _ => Vec::new(),
            };
            let notice = self.commit(
                GateMsg {
                    from: by,
                    to: vec![message.from],
                    kind: MessageKind::Decision,
                    body: String::new(),
                    reply_to: Some(seq),
                    depth: message.depth + 1,
                    routing: RoutingState::Addressed,
                    created_at: now,
                    decision: None,
                    urgent: false,
                },
                &recipients,
            );
            (Some(notice), delivered)
        };
        let recipients: Vec<usize> = targets
            .iter()
            .filter_map(|who| match who {
                Who::Agent(agent) => Some(*agent),
                Who::Human => None,
            })
            .collect();
        for agent in &recipients {
            let del = if action == DecisionAction::Redirect {
                GateDel {
                    routed_by: Some(by),
                    route_note: reason.clone(),
                    ..GateDel::new(false)
                }
            } else {
                GateDel::new(false)
            };
            self.deliveries.insert((seq, *agent), del);
        }
        for ((_, _), del) in self.deliveries.range_mut((seq, 0)..(seq + 1, 0)) {
            if del.needs_routing && del.state == DeliveryState::Pending {
                del.state = DeliveryState::Done;
            }
        }
        let decided = self.msg_mut(seq);
        decided.routing = if action == DecisionAction::Refuse {
            RoutingState::Dismissed
        } else {
            RoutingState::Routed
        };
        decided.decision = Some(GateDecision {
            by,
            action,
            to: targets.clone(),
            note: reason,
            notice,
            at: now,
        });
        Ok(Decided {
            recipients,
            to_human: action == DecisionAction::Redirect && targets.contains(&Who::Human),
            notice,
            notice_delivered,
            in_turn_before,
        })
    }

    /// Continue of a `capped` message (section 16): the rules of section 4.1
    /// with the roster of now, at depth 0, with the room event `Continued`
    /// in the same step. A gated message that names an active agent gets the
    /// decision `allow` of the human, after the order rule.
    fn continue_capped(
        &mut self,
        seq: Seq,
        closed: bool,
        now: UnixMillis,
    ) -> Result<Continued, String> {
        if closed {
            return Err("InvalidRoomState(closed)".to_owned());
        }
        if seq < 1 || seq > self.len() {
            return Err(format!("UnknownSeq({seq})"));
        }
        let message = self.msg(seq).clone();
        if message.routing != RoutingState::Capped {
            return Err("InvalidArguments".to_owned());
        }
        let named: Vec<Who> = message
            .to
            .iter()
            .copied()
            .filter(|who| *who != message.from && self.is_active(*who))
            .collect();
        let (routing, recipients) = self.route(message.from, &named, message.kind)?;
        let gated = matches!(
            routing,
            RoutingState::NeedsRouting | RoutingState::NeedsHuman
        );
        if gated {
            let targets = self.allow_targets(seq, None);
            if !targets.is_empty() {
                if let Some(earlier) = self
                    .waiting_of(message.from)
                    .into_iter()
                    .find(|earlier| *earlier < seq)
                {
                    return Err(format!("DecideEarlierFirst({seq}, {earlier})"));
                }
                for agent in &targets {
                    self.deliveries.insert((seq, *agent), GateDel::new(false));
                }
                let row = self.msg_mut(seq);
                row.depth = 0;
                row.routing = RoutingState::Routed;
                row.decision = Some(GateDecision {
                    by: Who::Human,
                    action: DecisionAction::Allow,
                    to: targets.iter().map(|agent| Who::Agent(*agent)).collect(),
                    note: None,
                    notice: None,
                    at: now,
                });
                self.events.push(GateEvent::Continued(seq));
                self.sent.push(GateEvent::Continued(seq));
                return Ok(Continued {
                    recipients: targets,
                    routing: RoutingState::Routed,
                    allowed: true,
                });
            }
        }
        let gate = routing == RoutingState::NeedsRouting;
        for agent in &recipients {
            self.deliveries.insert((seq, *agent), GateDel::new(gate));
        }
        let row = self.msg_mut(seq);
        row.depth = 0;
        row.routing = routing;
        self.events.push(GateEvent::Continued(seq));
        self.sent.push(GateEvent::Continued(seq));
        Ok(Continued {
            recipients,
            routing,
            allowed: false,
        })
    }

    /// The remove of an agent (design-m2 5.7, section 13.4). Each `pending`
    /// delivery fails, but a gate delivery of a decided message ends `done`.
    fn remove(&mut self, agent: usize) -> Result<(), String> {
        if self.removed[agent] {
            return Err("MemberNotFound".to_owned());
        }
        if self.moderator == Some(agent) {
            return Err("ModeratorRequired".to_owned());
        }
        self.removed[agent] = true;
        let decided: BTreeSet<Seq> = (1..=self.len())
            .filter(|seq| self.msg(*seq).decision.is_some())
            .collect();
        for ((seq, recipient), del) in &mut self.deliveries {
            if *recipient == agent && del.state == DeliveryState::Pending {
                del.state = if del.needs_routing && decided.contains(seq) {
                    DeliveryState::Done
                } else {
                    DeliveryState::Failed
                };
                del.input = None;
            }
        }
        Ok(())
    }

    /// The gate part of `SetModerator` (sections 10.2 and 13.4), in one step:
    /// an add (the room has no active moderator) makes a new agent the
    /// moderator; a replace keeps the agent. Each undecided message of an
    /// agent goes to `needs_routing`, and its gate delivery to the moderator
    /// is new: no row gives a new `pending` row; a `pending`, `done` or
    /// `failed` row becomes `pending` with no attempt and no re-flag; an
    /// `in_turn` row does not change (it returns through the finish of the
    /// old turn). Returns the moderator and the waiting messages, in `seq`
    /// order.
    fn set_moderator(&mut self) -> (usize, Vec<Seq>) {
        let moderator = match self.active_moderator() {
            Some(moderator) => moderator,
            None => {
                let agent = self.add_agent();
                self.moderator = Some(agent);
                agent
            }
        };
        let waiting: Vec<Seq> = (1..=self.len())
            .filter(|seq| matches!(self.msg(*seq).from, Who::Agent(_)) && self.is_undecided(*seq))
            .collect();
        for seq in &waiting {
            self.msg_mut(*seq).routing = RoutingState::NeedsRouting;
            let del = self
                .deliveries
                .entry((*seq, moderator))
                .or_insert_with(|| GateDel::new(true));
            if del.state != DeliveryState::InTurn {
                *del = GateDel::new(true);
            }
        }
        (moderator, waiting)
    }

    /// Section 13.8: each undecided message of the human of an earlier
    /// version becomes a normal message. Its deliveries lose the mark of a
    /// gate delivery and keep their state. The message is `addressed` with a
    /// delivery, else `stored_only`. Returns the changed messages.
    fn convert_human(&mut self) -> Vec<Seq> {
        let human: Vec<Seq> = (1..=self.len())
            .filter(|seq| self.msg(*seq).from == Who::Human && self.is_undecided(*seq))
            .collect();
        for seq in &human {
            let mut any = false;
            for (_, del) in self.deliveries.range_mut((*seq, 0)..(*seq + 1, 0)) {
                del.needs_routing = false;
                del.reflagged = false;
                any = true;
            }
            self.msg_mut(*seq).routing = if any {
                RoutingState::Addressed
            } else {
                RoutingState::StoredOnly
            };
        }
        human
    }
}

/// The answer of a command, by name, for the comparison with the model.
fn error_name(error: &HubError) -> String {
    match error {
        HubError::RoomClosed => "RoomClosed".to_owned(),
        HubError::UnknownMember { .. } => "UnknownMember".to_owned(),
        HubError::EmptyBody => "EmptyBody".to_owned(),
        HubError::BodyTooLarge { .. } => "BodyTooLarge".to_owned(),
        HubError::AllNotAllowed => "AllNotAllowed".to_owned(),
        HubError::UnknownReplyTo(_) => "UnknownReplyTo".to_owned(),
        HubError::KindNotAllowed(_) => "KindNotAllowed".to_owned(),
        HubError::NoRecipient => "NoRecipient".to_owned(),
        HubError::MemberNotFound(_) => "MemberNotFound".to_owned(),
        HubError::InvalidArguments(_) => "InvalidArguments".to_owned(),
        HubError::DuplicateSend { .. } => "DuplicateSend".to_owned(),
        HubError::NotModerator => "NotModerator".to_owned(),
        HubError::NotUndecided { seq, state } => format!("NotUndecided({seq}, {state})"),
        HubError::AlreadyDecided { seq, .. } => format!("AlreadyDecided({seq})"),
        HubError::NoRouteTarget => "NoRouteTarget".to_owned(),
        HubError::UnknownSeq(seq) => format!("UnknownSeq({seq})"),
        HubError::NoteTooLong { .. } => "NoteTooLong".to_owned(),
        HubError::CloseProposalOpen(seq) => format!("CloseProposalOpen({seq})"),
        HubError::InvalidRoomState { state } => format!("InvalidRoomState({state})"),
        HubError::TurnBudgetReached { budget } => format!("TurnBudgetReached({budget})"),
        HubError::SessionInUse => "SessionInUse".to_owned(),
        HubError::ModeratorRequired => "ModeratorRequired".to_owned(),
        HubError::NothingToAllow { seq } => format!("NothingToAllow({seq})"),
        HubError::DecideEarlierFirst { seq, earlier } => {
            format!("DecideEarlierFirst({seq}, {earlier})")
        }
        HubError::ReasonRequired => "ReasonRequired".to_owned(),
        HubError::WaitingLimit { .. } => "WaitingLimit".to_owned(),
        HubError::RefusedBefore { seq } => format!("RefusedBefore({seq})"),
        HubError::SessionReplaced => "SessionReplaced".to_owned(),
        HubError::AppUpdating => "AppUpdating".to_owned(),
        HubError::Changed => "Changed".to_owned(),
        HubError::Store(_) => "Store".to_owned(),
        other => format!("another error: {other:?}"),
    }
}

/// The draft of a gate decision.
fn decision_draft(choice: &Choice, names: Vec<String>, reason: Option<String>) -> DecisionDraft {
    match choice {
        Choice::Allow => DecisionDraft::Allow,
        Choice::Redirect { .. } => DecisionDraft::Redirect { to: names, reason },
        Choice::Refuse { .. } => DecisionDraft::Refuse { reason },
    }
}

// ----- The invariants of the gate on the rows (section 19.1) -----

/// One message row: the member IDs, and the state as text.
#[derive(Debug)]
struct GateMsgRow {
    seq: Seq,
    from: String,
    to: Vec<String>,
    kind: String,
    reply_to: Option<Seq>,
    state: String,
    created_at: UnixMillis,
}

/// One delivery row.
#[derive(Debug)]
struct GateDelRow {
    seq: Seq,
    recipient: String,
    state: String,
    needs_routing: bool,
}

/// One decision row.
#[derive(Debug)]
struct GateDecisionRow {
    seq: Seq,
    by: String,
    action: String,
    to: Vec<String>,
    notice: Option<Seq>,
    at: UnixMillis,
}

/// The rows of one room that the invariants of the gate read.
#[derive(Debug)]
struct GateRows {
    /// The kind, `is_moderator` and the remove of each member, by ID.
    members: BTreeMap<String, (String, bool, bool)>,
    messages: Vec<GateMsgRow>,
    deliveries: Vec<GateDelRow>,
    decisions: Vec<GateDecisionRow>,
    /// The room events of the gate, in the order of their IDs.
    events: Vec<GateEvent>,
    /// The ID of each `RoutingEscalated`, with its message.
    escalated_at: Vec<(i64, Seq)>,
    /// The ID of each set of the moderator (`ModeratorSet`,
    /// `EarlierModeratorReplaced`).
    sets: Vec<i64>,
}

impl GateRows {
    async fn read(raw: &mut sqlx::SqliteConnection, room: &RoomId) -> Self {
        let room = room.as_str();
        let members: Vec<(String, String, bool, bool)> = sqlx::query_as(
            "SELECT id, kind, is_moderator, removed_at IS NOT NULL FROM members WHERE room_id = ?",
        )
        .bind(room)
        .fetch_all(&mut *raw)
        .await
        .unwrap();
        #[allow(clippy::type_complexity)]
        let messages: Vec<(Seq, String, String, String, Option<Seq>, String, UnixMillis)> =
            sqlx::query_as(
                "SELECT seq, from_member, to_json, kind, reply_to, routing_state, created_at \
                 FROM messages WHERE room_id = ? ORDER BY seq",
            )
            .bind(room)
            .fetch_all(&mut *raw)
            .await
            .unwrap();
        let deliveries: Vec<(Seq, String, String, bool)> = sqlx::query_as(
            "SELECT seq, recipient, state, needs_routing FROM deliveries \
             WHERE room_id = ? ORDER BY seq, rowid",
        )
        .bind(room)
        .fetch_all(&mut *raw)
        .await
        .unwrap();
        #[allow(clippy::type_complexity)]
        let decisions: Vec<(Seq, String, String, String, Option<Seq>, UnixMillis)> =
            sqlx::query_as(
                "SELECT seq, decided_by, action, to_json, notice_seq, decided_at \
                 FROM routing_decisions WHERE room_id = ? ORDER BY seq",
            )
            .bind(room)
            .fetch_all(&mut *raw)
            .await
            .unwrap();
        let all: Vec<(i64, String, Option<Seq>)> = sqlx::query_as(
            "SELECT id, type, json_extract(payload_json, '$.seq') FROM room_events \
             WHERE room_id = ? AND type IN ('routing_escalated', 'continued', \
               'moderator_set', 'earlier_moderator_replaced') ORDER BY id",
        )
        .bind(room)
        .fetch_all(&mut *raw)
        .await
        .unwrap();
        let sets: Vec<i64> = all
            .iter()
            .filter(|(_, kind, _)| kind.ends_with("moderator_set") || kind.ends_with("replaced"))
            .map(|(id, _, _)| *id)
            .collect();
        let escalated_at: Vec<(i64, Seq)> = all
            .iter()
            .filter(|(_, kind, _)| kind == "routing_escalated")
            .map(|(id, _, seq)| (*id, seq.unwrap()))
            .collect();
        let events: Vec<(String, Option<Seq>)> = all
            .into_iter()
            .filter(|(_, kind, _)| kind == "routing_escalated" || kind == "continued")
            .map(|(_, kind, seq)| (kind, seq))
            .collect();
        let ids = |text: &str| serde_json::from_str::<Vec<String>>(text).unwrap();
        Self {
            members: members
                .into_iter()
                .map(|(id, kind, moderator, removed)| (id, (kind, moderator, removed)))
                .collect(),
            messages: messages
                .into_iter()
                .map(
                    |(seq, from, to, kind, reply_to, state, created_at)| GateMsgRow {
                        seq,
                        from,
                        to: ids(&to),
                        kind,
                        reply_to,
                        state,
                        created_at,
                    },
                )
                .collect(),
            deliveries: deliveries
                .into_iter()
                .map(|(seq, recipient, state, needs_routing)| GateDelRow {
                    seq,
                    recipient,
                    state,
                    needs_routing,
                })
                .collect(),
            decisions: decisions
                .into_iter()
                .map(|(seq, by, action, to, notice, at)| GateDecisionRow {
                    seq,
                    by,
                    action,
                    to: ids(&to),
                    notice,
                    at,
                })
                .collect(),
            events: events
                .into_iter()
                .map(|(kind, seq)| {
                    GateEvent::of(&kind, seq.unwrap())
                        .unwrap_or_else(|| panic!("a room event of the gate: {kind}"))
                })
                .collect(),
            escalated_at,
            sets,
        }
    }

    fn kind(&self, member: &str) -> &str {
        self.members
            .get(member)
            .map_or("unknown", |row| row.0.as_str())
    }

    fn is_moderator(&self, member: &str) -> bool {
        self.members.get(member).is_some_and(|row| row.1)
    }

    fn is_active_moderator(&self, member: &str) -> bool {
        self.members.get(member).is_some_and(|row| row.1 && !row.2)
    }

    fn is_active_agent(&self, member: &str) -> bool {
        self.members
            .get(member)
            .is_some_and(|row| row.0 == "agent" && !row.2)
    }
}

/// The invariants of the gate (section 19.1) on the rows of one room. They
/// read no model. `end`: after the drain of a case.
fn check_gate_rows(rows: &GateRows, end: bool, step: &str) {
    // `seq` has no gap.
    let seqs: Vec<Seq> = rows.messages.iter().map(|row| row.seq).collect();
    let no_gap: Vec<Seq> = (1..=Seq::try_from(seqs.len()).unwrap()).collect();
    assert_eq!(
        seqs, no_gap,
        "{step}: the seq values are 1 to n with no gap"
    );
    let message = |seq: Seq| &rows.messages[usize::try_from(seq - 1).unwrap()];
    let decision = |seq: Seq| rows.decisions.iter().find(|row| row.seq == seq);
    for row in &rows.messages {
        let seq = row.seq;
        let count = rows.decisions.iter().filter(|d| d.seq == seq).count();
        let decided = ["routed", "dismissed"].contains(&row.state.as_str());
        // Exactly one decision row for `routed` and `dismissed`, and none for
        // each other state.
        assert_eq!(
            count,
            usize::from(decided),
            "{step}: message {seq} is {} and has {count} decision rows",
            row.state
        );
        let human = rows.kind(&row.from) == "human";
        // No message of the human waits at the gate, and no decision takes
        // one.
        assert!(
            !(human && ["needs_routing", "needs_human"].contains(&row.state.as_str())),
            "{step}: the message {seq} of the human is {}",
            row.state
        );
        assert!(
            !(human && count > 0),
            "{step}: the message {seq} of the human has a decision"
        );
        // Invariant 5: after the drain no message waits for the moderator.
        // The M2 runner also lets the human decide each message, and checks
        // that none stays in `needs_human` (`check_no_waiting`).
        assert!(
            !(end && row.state == "needs_routing"),
            "{step}: after the drain message {seq} is needs_routing, not decided or needs_human"
        );
        // Invariant 7: the gate delivery follows the state, at each commit.
        // An undecided message in `needs_routing` has a gate delivery to the
        // active moderator that is `pending` or `in_turn`. So an undecided
        // message with a `done` or `failed` gate delivery, or with none, is
        // `needs_human`.
        if !decided && row.state == "needs_routing" {
            let live: Vec<&GateDelRow> = rows
                .deliveries
                .iter()
                .filter(|del| {
                    del.seq == seq
                        && del.needs_routing
                        && ["pending", "in_turn"].contains(&del.state.as_str())
                })
                .collect();
            assert!(
                live.len() == 1 && rows.is_active_moderator(&live[0].recipient),
                "{step}: message {seq} is needs_routing with no decision, and its live gate deliveries are {live:?}"
            );
        }
    }
    for decision in &rows.decisions {
        let decided = message(decision.seq);
        let notice = match decision.action.as_str() {
            "allow" | "redirect" | "refuse" => decision.notice,
            other => panic!("{step}: message {} has the decision {other}", decision.seq),
        };
        if decision.action == "allow" {
            assert_eq!(
                notice, None,
                "{step}: the allow of message {} has a decision notice",
                decision.seq
            );
            continue;
        }
        // Each redirect and each refusal has a decision notice from the
        // decider to the sender, after the message, at the time of the
        // decision (one read of the clock).
        let notice = notice.unwrap_or_else(|| {
            panic!(
                "{step}: the {} of message {} has no decision notice",
                decision.action, decision.seq
            )
        });
        let row = message(notice);
        assert!(
            row.kind == "decision"
                && row.from == decision.by
                && row.to == vec![decided.from.clone()]
                && row.reply_to == Some(decision.seq)
                && notice > decision.seq
                && row.created_at == decision.at,
            "{step}: the decision notice {notice} of message {} is {row:?}; the decision is {decision:?}",
            decision.seq
        );
        // No decision notice goes to the human.
        assert_eq!(
            rows.kind(&decided.from),
            "agent",
            "{step}: the decision notice {notice} goes to a member that is not an agent"
        );
        // The notice has a delivery only for the sender, and the sender has
        // one when it is an active agent.
        let recipients: Vec<&str> = rows
            .deliveries
            .iter()
            .filter(|del| del.seq == notice)
            .map(|del| del.recipient.as_str())
            .collect();
        assert!(
            recipients
                .iter()
                .all(|recipient| *recipient == decided.from)
                && (recipients.len() == 1 || !rows.is_active_agent(&decided.from)),
            "{step}: the decision notice {notice} has the deliveries {recipients:?}"
        );
    }
    for del in &rows.deliveries {
        let row = message(del.seq);
        if del.needs_routing {
            // A gate delivery goes only to the moderator, and a pending one
            // only for an undecided message.
            assert!(
                rows.is_moderator(&del.recipient),
                "{step}: the gate delivery of message {} goes to {}, not to the moderator",
                del.seq,
                del.recipient
            );
            assert!(
                del.state != "pending"
                    || (decision(del.seq).is_none()
                        && ["needs_routing", "needs_human"].contains(&row.state.as_str())),
                "{step}: message {} is {} and has a pending gate delivery",
                del.seq,
                row.state
            );
            continue;
        }
        // No message of an agent goes to another agent past the gate: the
        // moderator and the human are not gated, and a gate decision `allow`
        // or `redirect` (also Continue) names the recipient.
        let gated = rows.kind(&row.from) == "agent"
            && !rows.is_moderator(&row.from)
            && rows.kind(&del.recipient) == "agent"
            && !rows.is_moderator(&del.recipient);
        if gated {
            let allowed = decision(del.seq).is_some_and(|decision| {
                ["allow", "redirect"].contains(&decision.action.as_str())
                    && decision.to.contains(&del.recipient)
            });
            assert!(
                allowed,
                "{step}: message {} of the agent {} has a delivery to the agent {} with no gate decision",
                del.seq, row.from, del.recipient
            );
        }
    }
    // A `RoutingEscalated` only for a message of an agent that went to
    // `needs_human`, or that was decided later. A set of the moderator sends
    // each waiting message to it again (section 13.4): then a message can be
    // `needs_routing` after its event, and escalate one more time. With no
    // set after it, a message has one `RoutingEscalated` at most.
    let mut escalated: BTreeMap<Seq, i64> = BTreeMap::new();
    for (id, seq) in &rows.escalated_at {
        let set_after = |since: i64| rows.sets.iter().any(|set| *set > since);
        if let Some(earlier) = escalated.insert(*seq, *id) {
            assert!(
                rows.sets.iter().any(|set| *set > earlier && set < id),
                "{step}: two RoutingEscalated events for message {seq} with no set of the moderator between them"
            );
        }
        let row = message(*seq);
        let state_ok = ["needs_human", "routed", "dismissed"].contains(&row.state.as_str())
            || (row.state == "needs_routing" && set_after(*id));
        assert!(
            rows.kind(&row.from) == "agent" && state_ok,
            "{step}: RoutingEscalated for message {seq}, which is {} from {}",
            row.state,
            row.from
        );
    }
}

/// Invariant 5 of section 19.1, the half of the human: after a drain in which
/// the human decided each waiting message, no message is `needs_routing` or
/// `needs_human`. A message in `needs_human` that the human cannot decide
/// stays, and fails here.
fn check_no_waiting(rows: &GateRows, step: &str) {
    for row in &rows.messages {
        assert!(
            !["needs_routing", "needs_human"].contains(&row.state.as_str()),
            "{step}: after the drain message {} is {}, not decided",
            row.seq,
            row.state
        );
    }
}

/// The room events of the gate in the store are the events of the model. The
/// order of the events of one `recover` is the order of its update, so the
/// test compares them as sets.
fn check_gate_events(rows: &GateRows, model: &GateModel, step: &str) {
    let mut got = rows.events.clone();
    got.sort();
    let mut expected = model.events.clone();
    expected.sort();
    assert_eq!(got, expected, "{step}: the room events of the gate");
}

/// The room events of the gate that the hub sent in an operation are the
/// events that the model sends: the rows that the store returned. Takes them
/// from the model.
fn check_sent_events(seen: &mut Vec<GateEvent>, model: &mut GateModel, step: &str) {
    seen.sort();
    let mut expected = std::mem::take(&mut model.sent);
    expected.sort();
    assert_eq!(
        *seen, expected,
        "{step}: the room events of the gate that the hub sent"
    );
}

/// The last `MessageAppended` of each message in an operation shows the state
/// of the model.
fn check_appended_states(appended: &[(Seq, RoutingState)], model: &GateModel, step: &str) {
    let mut last: BTreeMap<Seq, RoutingState> = BTreeMap::new();
    for (seq, state) in appended {
        last.insert(*seq, *state);
    }
    for (seq, state) in last {
        assert_eq!(
            state,
            model.msg(seq).routing,
            "{step}: the last MessageAppended of message {seq} shows the state {state}"
        );
    }
}

// ----- The M1 model: the rules, stated without the code under test -----

/// One open input of an agent: its ID and the `seq` values that its claim
/// answered.
#[derive(Debug, Clone)]
struct OpenInput {
    id: String,
    seqs: BTreeSet<Seq>,
}

/// The M1 model: the gate model of the room, and the turns of the agents.
/// The moderator is the last agent.
#[derive(Debug)]
struct Model {
    gate: GateModel,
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
    /// `agents`: the count of agents, the moderator included.
    fn new(agents: usize) -> Self {
        Self {
            gate: GateModel::new(agents, Some(agents - 1)),
            open: vec![VecDeque::new(); agents],
            closed: vec![None; agents],
            last_turn_depth: vec![None; agents],
            inputs: 0,
            paused: false,
        }
    }

    fn moderator(&self) -> usize {
        self.gate.moderator.unwrap()
    }

    fn next_seq(&self) -> Seq {
        self.gate.next_seq()
    }

    fn message(&self, seq: Seq) -> &GateMsg {
        self.gate.msg(seq)
    }

    fn new_input(&mut self) -> String {
        self.inputs += 1;
        format!("in-{}", self.inputs)
    }

    fn pending(&self, agent: usize) -> Vec<Seq> {
        self.gate
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.state == DeliveryState::Pending
            })
            .map(|((seq, _), _)| *seq)
            .collect()
    }

    /// What a claim of the agent takes now: nothing while the room is
    /// paused (PRD 7.2), else the claim of the gate model.
    fn claimable(&self, agent: usize) -> Vec<Seq> {
        if self.paused {
            return Vec::new();
        }
        self.gate.claimable(agent)
    }

    fn pending_count(&self, agent: usize) -> u32 {
        self.gate.pending_count(agent)
    }

    fn in_turn(&self, agent: usize) -> Vec<(Seq, String)> {
        self.gate.in_turn(agent)
    }

    /// The message that a valid send makes (PRD 7.1; `docs/design-m5.md`,
    /// section 4.1), and its recipients.
    fn expect_send(
        &self,
        from: Who,
        to: &[Who],
        kind: MessageKind,
        reply_to: Option<Seq>,
        body: String,
    ) -> (GateMsg, Vec<usize>) {
        // The sender's own name is ignored. A name two times is one entry, at
        // its first place.
        let mut ordered: Vec<Who> = Vec::new();
        for who in to {
            if *who != from && !ordered.contains(who) {
                ordered.push(*who);
            }
        }
        let (routing, recipients) = self
            .gate
            .route(from, &ordered, kind)
            .unwrap_or_else(|error| panic!("the model refuses a valid send: {error}"));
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
        let message = GateMsg {
            from,
            to: ordered,
            kind,
            body,
            reply_to,
            depth,
            routing,
            created_at: 0,
            decision: None,
            urgent: false,
        };
        (message, recipients)
    }

    fn claim(&mut self, agent: usize, input: &str) -> Vec<Seq> {
        if self.paused {
            return Vec::new();
        }
        self.gate.claim(agent, input)
    }

    /// The end of a turn for one or more inputs (PRD 7.4; design 4.1 and 10,
    /// items 4 and 7; `docs/design-m5.md`, section 4.3).
    fn finish(
        &mut self,
        agent: usize,
        inputs: &[String],
        outcome: Outcome,
        turn: &str,
    ) -> Finished {
        let finished = self.gate.finish(agent, inputs, outcome, Some(turn));
        if matches!(outcome, Outcome::Done | Outcome::CountedRetry)
            && let Some(depth) = finished
                .named
                .iter()
                .map(|seq| self.message(*seq).depth)
                .max()
        {
            self.last_turn_depth[agent] = Some(depth);
        }
        self.open[agent].retain(|open| !inputs.contains(&open.id));
        self.closed[agent] = inputs.last().cloned();
        finished
    }

    /// A restart after a crash: `recover` of the gate model. The open inputs
    /// are gone.
    fn recover(&mut self) -> RecoveryReport {
        let (report, _) = self.gate.recover();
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
    Send(Box<(GateMsg, Vec<usize>)>),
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
    /// A connection of the test, for the invariants of the gate.
    raw: sqlx::SqliteConnection,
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
    /// A room with these agents and the moderator, which is the last agent.
    async fn start(agents: usize) -> Self {
        let h = Harness::open().await;
        let mut names: Vec<String> = (0..agents).map(|index| format!("a{index}")).collect();
        let (room, human, ids) = h.room(ROOM_NAME, &names).await;
        names.push(MODERATOR_NAME.to_owned());
        let raw = raw_connection(&h.path).await;
        Self {
            h,
            raw,
            room,
            human,
            agents: ids,
            names,
            model: Model::new(agents + 1),
            bodies: 0,
            step: "start".to_owned(),
        }
    }

    fn n(&self) -> usize {
        self.model.gate.n
    }

    /// The count of agents that are not the moderator.
    fn workers(&self) -> usize {
        self.n() - 1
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
        let count = self.model.gate.len();
        pick.filter(|_| count > 0)
            .map(|pick| Seq::from(pick) % count + 1)
    }

    /// The `to` of a human send: the names, and the agents that they name.
    fn targets(&self, targets: &Targets) -> (Vec<String>, Vec<Who>) {
        match targets {
            Targets::All => (
                vec![ALL_MEMBERS.to_owned()],
                self.model
                    .gate
                    .active_agents()
                    .into_iter()
                    .map(Who::Agent)
                    .collect(),
            ),
            Targets::Nobody => (Vec::new(), Vec::new()),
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

    /// The effects of the operation. Call it after the model has the
    /// operation: it also checks the state of the last `MessageAppended` of
    /// each message, the room events of the gate that the hub sent, and the
    /// rows at each wake (the pending count of the member and the count of
    /// `needs_human`: the re-flag and the change to `needs_human` are in the
    /// transaction of the finish).
    fn take_effects(&mut self) -> Effects {
        let mut effects = Effects::default();
        let mut states = Vec::new();
        let mut events = Vec::new();
        for seen in self.h.rec.take_seen() {
            match seen {
                Seen::Appended {
                    room,
                    seq,
                    failed_for,
                    routing,
                } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                    effects.appended.push((seq, failed_for));
                    states.push((seq, routing));
                }
                Seen::GateEvent { room, event } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                    events.push(event);
                }
                Seen::Pending { member, count } => {
                    effects.last_pending.insert(member, count);
                }
                Seen::Wake {
                    member,
                    next_seq,
                    pending,
                    needs_human,
                    ..
                } => {
                    let agent = self.agents.iter().position(|id| *id == member).unwrap();
                    assert_eq!(
                        (pending, needs_human),
                        (
                            self.model.pending_count(agent),
                            self.model.gate.needs_human_count()
                        ),
                        "{}: at the wake of {} the store has (pending count, needs_human count) that the model has only before the operation",
                        self.step,
                        self.names[agent]
                    );
                    effects.wakes.push(member);
                    effects.wake_next_seqs.push(next_seq);
                }
                Seen::Urgent { .. } | Seen::Deleted { .. } => {
                    panic!("{}: an M4 hook in the M1 test: {seen:?}", self.step);
                }
            }
        }
        effects.wakes.sort();
        check_appended_states(&states, &self.model.gate, &self.step);
        check_sent_events(&mut events, &mut self.model.gate, &self.step);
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
    fn check_no_effects(&mut self) {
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
    /// the open deliveries of `agents`, each delivery of `seqs`, and the
    /// invariants of the gate.
    async fn check_rows(&mut self, agents: &[usize], seqs: &[Seq]) {
        let rows = GateRows::read(&mut self.raw, &self.room).await;
        check_gate_rows(&rows, false, &self.step);
        check_gate_events(&rows, &self.model.gate, &self.step);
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
            let del = GateDel {
                state: row.state,
                attempts: row.attempts,
                input: row.input_id.map(|input| input.0),
                turn: row.turn_id.map(|turn| turn.0),
                needs_routing: row.needs_routing,
                reflagged: row.reflagged,
                routed_by: row.routed_by.map(|id| self.who_of(&id)),
                route_note: row.route_note,
            };
            let old = actual.insert(agent, del);
            assert!(
                old.is_none(),
                "{}: message {seq} has two deliveries for one agent",
                self.step
            );
        }
        let expected: BTreeMap<usize, GateDel> = self
            .model
            .gate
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

    /// The member of an ID.
    fn who_of(&self, id: &MemberId) -> Who {
        if *id == self.human {
            return Who::Human;
        }
        Who::Agent(
            self.agents
                .iter()
                .position(|agent| agent == id)
                .unwrap_or_else(|| panic!("{}: {id} is not a member", self.step)),
        )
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
            Op::Claim { agent, decide } => {
                let agent = agent % self.n();
                self.claim_with(agent, *decide).await;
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
        // M5 (decision P3): a reply decides nothing.
        let seq = self.model.gate.commit(expected.0, &expected.1);
        self.check_send_effects(seq, &expected.1);
        self.check_message(seq).await;
        self.check_rows(&[], &[seq]).await;
    }

    /// The receipt of a send (`docs/design-m5.md`, section 5.1): a message
    /// that waits at the gate names nobody in `delivered_to`, and tells why
    /// it waits.
    fn check_receipt(&self, receipt: &PostReceipt, expected: &(GateMsg, Vec<usize>)) {
        let (message, recipients) = expected;
        assert_eq!(
            receipt.seq,
            self.model.next_seq(),
            "{}: the seq of the receipt is the next seq (check 1)",
            self.step
        );
        let waits = message.routing == RoutingState::NeedsRouting;
        let delivered: Vec<String> = if waits {
            Vec::new()
        } else {
            recipients
                .iter()
                .map(|agent| self.names[*agent].clone())
                .collect()
        };
        assert_eq!(
            receipt.delivered_to, delivered,
            "{}: delivered_to",
            self.step
        );
        assert_eq!(
            receipt.to_human,
            message.to.contains(&Who::Human),
            "{}: to_human",
            self.step
        );
        // The moderator of the M1 room never stops, so the message waits for
        // it.
        assert_eq!(
            receipt.waiting,
            waits.then_some(WaitReason::Moderator),
            "{}: waiting",
            self.step
        );
        assert_eq!(receipt.notice_seq, None, "{}: notice_seq", self.step);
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
    /// wakes each recipient one time (design 4.1, step 5). The recipient of
    /// a gate delivery is the moderator.
    fn check_send_effects(&mut self, seq: Seq, recipients: &[usize]) {
        self.check_no_problems();
        let effects = self.take_effects();
        assert_eq!(
            effects.appended,
            vec![(seq, BTreeSet::new())],
            "{}: one MessageAppended for the new message",
            self.step
        );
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

    /// A claim. The moderator decides the gate items of its batch.
    async fn claim(&mut self, agent: usize) {
        self.claim_with(agent, true).await;
    }

    async fn claim_with(&mut self, agent: usize, decide: bool) {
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
                seqs: seqs.iter().copied().collect(),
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
        if decide && agent == self.model.moderator() {
            self.moderate(&seqs).await;
        }
    }

    /// The runner plays the moderator in its turn: it allows each gate item
    /// of the batch, in `seq` order (`docs/design-m5.md`, section 19.1).
    async fn moderate(&mut self, seqs: &[Seq]) {
        let moderator = self.model.moderator();
        for seq in seqs {
            if self.model.gate.deliveries[&(*seq, moderator)].needs_routing
                && self.model.gate.is_undecided(*seq)
            {
                // The order rule: the earlier messages of the sender first.
                let from = self.model.message(*seq).from;
                for earlier in self.model.gate.waiting_of(from) {
                    if earlier <= *seq {
                        self.decide_one(earlier).await;
                    }
                }
            }
        }
    }

    /// One decision of the moderator: `allow`, and a refusal with a reason
    /// when the message names no agent to allow.
    async fn decide_one(&mut self, seq: Seq) {
        let step = std::mem::take(&mut self.step);
        self.step = format!("{step}: the moderator decides message {seq}");
        let moderator = self.model.moderator();
        let choice = if self
            .model
            .gate
            .allow_targets(seq, Some(moderator))
            .is_empty()
        {
            Choice::Refuse { reason: true }
        } else {
            Choice::Allow
        };
        let reason = "the message names no agent".to_owned();
        let draft = decision_draft(&choice, Vec::new(), Some(reason.clone()));
        let answer = self
            .h
            .hub
            .decide(
                PostOrigin::Member(self.agents[moderator].clone()),
                self.room.clone(),
                seq,
                draft,
            )
            .await;
        let receipt = answer.unwrap_or_else(|error| {
            panic!("{}: the hub refused a valid decision: {error:?}", self.step)
        });
        let decided = self
            .model
            .gate
            .decide(Who::Agent(moderator), seq, &choice, Some(&reason), false, 0)
            .unwrap_or_else(|error| panic!("{}: the model refuses: {error}", self.step));
        let delivered: Vec<String> = decided
            .recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(
            (
                receipt.seq,
                receipt.delivered_to.clone(),
                receipt.to_human,
                receipt.notice_seq,
                receipt.waiting
            ),
            (seq, delivered, decided.to_human, decided.notice, None),
            "{}: the receipt of the decision",
            self.step
        );
        let mut seqs = vec![seq];
        if let Some(notice) = decided.notice {
            self.notice_body(notice, seq, &reason).await;
            seqs.push(notice);
        }
        self.check_no_problems();
        let effects = self.take_effects();
        let mut appended: Vec<Seq> = effects.appended.iter().map(|(seq, _)| *seq).collect();
        appended.sort_unstable();
        assert_eq!(appended, seqs, "{}: the MessageAppended events", self.step);
        let mut wakes: BTreeSet<MemberId> = decided
            .recipients
            .iter()
            .map(|agent| self.agents[*agent].clone())
            .collect();
        if decided.notice_delivered
            && let Who::Agent(sender) = self.model.message(seq).from
        {
            wakes.insert(self.agents[sender].clone());
        }
        assert_eq!(
            effects.wakes,
            wakes.into_iter().collect::<Vec<_>>(),
            "{}: a decision wakes each recipient and the sender of a decision notice",
            self.step
        );
        self.check_woken_after_commit(&effects, *seqs.last().unwrap());
        self.check_pending_events(&effects);
        for seq in &seqs {
            self.check_message(*seq).await;
        }
        self.check_rows(&[], &seqs).await;
        self.step = step;
    }

    /// The body of a decision notice comes from the template of the store
    /// (`templates/notice.txt`): it names the decided message and the
    /// reason. The model takes it from the store.
    async fn notice_body(&mut self, notice: Seq, seq: Seq, reason: &str) {
        let rows = self
            .h
            .store()
            .messages(&self.room, Some(notice - 1), 1, None)
            .await
            .unwrap();
        let body = rows[0].body.clone();
        assert!(
            body.contains(&format!("#{seq}")) && body.contains(reason),
            "{}: the decision notice {notice} is {body:?}",
            self.step
        );
        self.model.gate.msg_mut(notice).body = body;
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
            let name = |who: Who| self.name(who);
            let (routing, body) = self.model.gate.item(agent, item.seq, &name);
            assert_eq!(
                item.routing, routing,
                "{}: the routing label of item {}",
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
        let finished = self.model.finish(agent, &inputs, outcome, &turn);

        self.check_no_problems();
        let effects = self.take_effects();
        // A failed delivery shows again, with each failed recipient of its
        // message (design 4.1). A message that went to `needs_human` shows
        // again after them (`docs/design-m5.md`, section 4.3).
        let mut appended: Vec<(Seq, BTreeSet<MemberId>)> = finished
            .failed
            .iter()
            .chain(&finished.escalated)
            .map(|seq| {
                let failed_for = self
                    .model
                    .gate
                    .failed_for(*seq)
                    .into_iter()
                    .map(|agent| self.agents[agent].clone())
                    .collect();
                (*seq, failed_for)
            })
            .collect();
        appended.sort();
        let mut actual = effects.appended.clone();
        actual.sort();
        assert_eq!(
            actual, appended,
            "{}: one MessageAppended with failedFor for each delivery that failed, and one for each message that went to needs_human",
            self.step
        );
        // After a retry the hub wakes the member when it has a pending
        // delivery. After `Done` it does not wake (design 4.1), but after a
        // re-flag it wakes the moderator (`docs/design-m5.md`, section 5.5).
        let wakes = if (outcome != Outcome::Done && self.model.pending_count(agent) > 0)
            || finished.reflagged
        {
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
                let (message, recipients) = *expected;
                let seq = self.model.gate.commit(message, &recipients);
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
        let (message, recipients) = expected;
        let seq = self.model.gate.commit(message, &recipients);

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
        let mut wakes: Vec<MemberId> = recipients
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
            // The moderator can send to `all`: only another agent is
            // refused.
            Invalid::AgentToAll(agent) => (
                hub.post(
                    self.origin(Who::Agent(agent % self.workers())),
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
                // M5 (`docs/design-m5.md`, section 4.3): a finish whose rows
                // are only gate deliveries of undecided messages that go back
                // the first time writes no input ID and no turn ID, so the
                // trigger cannot fire: it is a normal finish (the re-flag).
                let only_reflags = !seqs.is_empty()
                    && seqs.iter().all(|seq| {
                        self.model
                            .gate
                            .deliveries
                            .get(&(*seq, agent))
                            .is_some_and(|del| del.needs_routing && !del.reflagged)
                            && self.model.gate.is_undecided(*seq)
                    });
                if only_reflags {
                    self.finish(agent, vec![input], Outcome::Done).await;
                    return;
                }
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
    /// claims and finishes with `Done` until a claim answers `None`. The
    /// moderator decides each gate item of its claims, and its decisions
    /// give the other agents new deliveries: the drain runs again until no
    /// agent has a delivery to claim.
    async fn drain(&mut self) {
        if self.model.paused {
            self.step = "drain: the room runs again".to_owned();
            self.crash(false).await;
        }
        for round in 0.. {
            assert!(round < 16, "the drain does not end");
            self.drain_round().await;
            if (0..self.n()).all(|agent| self.model.claimable(agent).is_empty()) {
                break;
            }
        }
    }

    async fn drain_round(&mut self) {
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

    /// The checks of issue #73 after the drain, and the invariants of the
    /// gate at the end: no message waits for the moderator.
    async fn check_end(&mut self) {
        let gate = GateRows::read(&mut self.raw, &self.room).await;
        check_gate_rows(&gate, true, &self.step);
        check_gate_events(&gate, &self.model.gate, &self.step);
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
    let claim = Op::Claim {
        agent: 0,
        decide: true,
    };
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

/// The minimal case of a failure of CI (seed `cc 4c2d83d5...`, review of PR
/// #419, P1-1), as a fixed case: an agent sends to nobody (rule 6), the
/// moderator (agent 3) claims the gate item and decides nothing, then a
/// faulted finish of that turn. The first finish with no decision only
/// re-flags the gate delivery (no input ID and no turn ID,
/// `docs/design-m5.md`, section 4.3), so the fault trigger cannot fire: the
/// finish commits and wakes the moderator. A second turn with no decision
/// then gives `needs_human`.
#[test]
fn a_faulted_finish_of_a_turn_with_no_decision_is_the_re_flag() {
    let claim = Op::Claim {
        agent: 3,
        decide: false,
    };
    let case = Case {
        agents: 3,
        ops: vec![
            Op::AgentSend {
                from: 1,
                to: Vec::new(),
                kind: Kind::Default,
                reply_to: None,
                large: None,
            },
            claim.clone(),
            Op::Fault(Fault::Finish(3)),
            claim,
            Op::Fault(Fault::Finish(3)),
        ],
    };
    run_with_limit(&case.clone(), run_case(case));
}

// ----- Sends from 4 tasks at the same time -----

/// One send of the concurrent test: the room, the sender (0 is the human, 1
/// and 2 are the agents) and the recipient (an agent index, or the human for
/// an agent when `to_human`). A send of an agent to the other agent waits
/// at the gate: its one delivery is the gate delivery to the moderator.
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
/// acknowledged send (an index into the agents of the room, the moderator
/// last), in the order of the task.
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
                            // Rule 6: the gate delivery to the moderator.
                            (origin, format!("a{}", 1 - from), Some(2))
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

    for (index, (room, human, agents)) in rooms.iter().enumerate() {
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
            let actual: Vec<(MemberId, bool)> = h
                .store()
                .deliveries(room, row.seq)
                .await
                .unwrap()
                .into_iter()
                .map(|delivery| (delivery.recipient, delivery.needs_routing))
                .collect();
            let gated = row.from != *human && recipient.is_some();
            let expected: Vec<(MemberId, bool)> = recipient
                .iter()
                .map(|agent| (agents[*agent].clone(), gated))
                .collect();
            let state = if gated {
                RoutingState::NeedsRouting
            } else {
                RoutingState::Addressed
            };
            assert_eq!(
                row.routing_state, state,
                "the state of message {} of room {index}",
                row.seq
            );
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
// Issue #229 (`docs/design-m2.md`, section 12), with the gate of M5 (issue
// 4.1, `docs/design-m5.md`, section 19.1). A second model plays a room with a
// moderator and random settings against the real hub, with a manual wall
// clock. The model of the messages, the deliveries and the decisions is the
// gate model (`GateModel`). The operations: sends of the human and the agents
// (with duplicates, the waiting limit and the refused resend), claims,
// finishes, the turns of the moderator (it allows each gate item, or one
// item gets a redirect, a refusal or no decision), the gate decisions of the
// moderator and of the human (allow, redirect, refuse), Continue, the close
// proposal, pause, resume, close, reopen, the remove of a member, new
// settings, time that passes (the time limit of the gate and the turn rate)
// and crashes.
//
// After each operation the test reads each row of the room with its own
// SQLite connection and compares it with the model: the room, the members,
// each message, each delivery, each decision, each turn row and the room
// events of the gate. It checks the invariants of the gate on the rows
// (`check_gate_rows`). It also compares the answer, the wakes, the pending
// count of each `MemberChanged` event, the state of the last
// `MessageAppended` of each message and the room events of the gate that
// the hub sent. Then it checks liveness: an idle agent whose claim the gate
// opens has a wake (or a timer of its turn rate hold) that makes the
// supervisor claim (review of PR #240). At the end a drain plays the
// supervisor and the human until nothing is pending: `seq` has no gaps, each
// delivery is `done` or `failed`, and no message waits for the moderator.
//
// Each wake comes after the last commit of its command (`docs/design-m2.md`,
// section 5.2): at the wake the store already holds the `next_seq`, the
// pending count of the member, the decision rows and the count of
// `needs_human` that the model expects after the operation. So the re-flag
// and the change to `needs_human` are in the transaction of the finish. A
// crash comes between two commands (`Op2::Crash`), or between the message
// and the proposal of a close proposal (`Op2::Split`, issue #262).
//
// The store and the hub use the same manual clock (`Store::open_with_clock`,
// issue #262). So the `created_at` of a message and the `started_at` of a
// turn row are the manual time, and the duplicate check and the turn rate
// apply in the whole case, also after a large step of the clock.
//
// M5 removed these operations of M2, because their rule no longer exists:
//
// - The reply decision (decision P3: a reply decides nothing). The send of
//   the human with `reply_to` stays an operation, and the model gives it no
//   decision. `tests/hub_gate.rs`,
//   `no_decision_takes_a_waiting_message_of_the_human`, and the routing
//   rules of the gate model cover it.
// - `Split::Decide` and `Split::Reply` (`close_decided` after a decision): a
//   gate decision closes the gate deliveries of its message in its own
//   transaction. `tests/hub_gate.rs`,
//   `a_fault_at_each_write_of_a_decision_leaves_no_row`, covers it.
// - The remove of the moderator and `Split::RemoveModerator`: the hub
//   refuses it (`ModeratorRequired`). `Op2::Remove` of the moderator now
//   expects that error. `tests/hub_moderator.rs`,
//   `the_moderator_is_never_removed`, covers it.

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

/// Who calls a decision or a close proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caller {
    Human,
    /// The agent with `is_moderator`.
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
    /// M5: an index into the values of `waiting_per_agent`.
    waiting: u8,
    /// Issue #447: an index into the values of `moderator_turns_per_hour`.
    moderator: u8,
}

fn settings_of(pick: SettingsPick) -> RoomSettings {
    let at = |values: &[Option<u32>], index: u8| values[usize::from(index) % values.len()];
    // A budget holds before the turn rate, so most rooms have none: then
    // the turn rate holds too.
    let budgets = [None, None, None, Some(1), Some(3)];
    // Issue #447: each count limit can be `None`, no limit.
    RoomSettings {
        depth_cap: at(
            &[Some(1), Some(1), Some(2), Some(100), None],
            pick.depth_cap,
        ),
        turns_per_agent_per_hour: at(&[Some(1), Some(1), Some(2), Some(600), None], pick.turns),
        concurrent_turns: at(
            &[Some(1), Some(2), Some(3), Some(16), None],
            pick.concurrent,
        ),
        turn_budget: at(&budgets, pick.budget),
        duplicate_window_secs: if pick.duplicate { 60 } else { 0 },
        routing_timeout_secs: if pick.short_timeout { 30 } else { 300 },
        moderator_turns_per_hour: at(&[Some(120), Some(120), Some(120), None], pick.moderator),
        waiting_per_agent: at(&[Some(1), Some(2), Some(5), Some(50), None], pick.waiting),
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
    /// come often. A turn of the moderator decides each gate item of its
    /// batch in `seq` order, as it does through the bus: `allow`, but the
    /// item that `decide` picks gets its choice (`None`: no decision).
    /// `agent` at or above `M2_MAX_AGENTS` names the moderator, so that
    /// its turns come often.
    Turn {
        agent: usize,
        to: Vec<To>,
        outcome: Outcome,
        decide: Option<(u8, Option<Choice>)>,
    },
    Finish {
        agent: usize,
        outcome: Outcome,
        picks: Vec<u8>,
    },
    /// A gate decision. `undecided`: pick an undecided message when one
    /// exists.
    Decide {
        by: Caller,
        pick: u8,
        undecided: bool,
        choice: Choice,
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
    // M5 (issue 4.1). The test plays the moderator in `Turn`, and the human
    // and the moderator in `Decide`.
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
    /// The updater (`docs/design-updater.md`, section 7.1): the update
    /// service turns the hold on new work on or off (`SetUpdateHold`).
    Hold {
        on: bool,
    },
    // M5 (issue 5.2; `docs/design-m5.md`, section 19.1). The test plays the
    // moderator, the human and the supervisor of a replace.
    /// An agent that is not the moderator sends to agents, to nobody, or to
    /// a mix with the moderator and the human.
    GatedSend {
        from: usize,
        to: Vec<To>,
        reply_to: Option<u8>,
    },
    /// `count` gated sends of the agents that are not the moderator, then
    /// with `plain` a message of the human to the moderator, then one turn of
    /// the moderator with `steps` (section 5.2: the claim takes the first
    /// `MAX_GATE_ITEMS` gate rows and the plain row after them).
    Burst {
        count: u8,
        plain: bool,
        steps: Vec<Step5>,
    },
    /// One turn of the moderator: the claim, with `advance` the clock passes
    /// the time limit while the turn runs, then each step in its order (a
    /// decision of the moderator or of the human on an item of the batch,
    /// or no decision), then the finish with `outcome`. A turn with an
    /// undecided item and `Done` is also the end of a turn that the human
    /// stopped (`ModeratorStop`, section 4.3).
    ModeratorTurn {
        steps: Vec<Step5>,
        advance: Option<u8>,
        outcome: Outcome,
    },
    /// Two turns of the moderator in a row that decide nothing: the
    /// re-flag, then the change to `needs_human` (sections 4.3 and 5.5).
    UndecidedTurns,
    /// Continue of a capped message under the order rule (section 16): `b`
    /// sends a gated message to `a` (it waits), `a` sends to `b` and the
    /// human allows it, `b` sends to `a` in the turn of that delivery (over
    /// the depth cap 1), Continue of it (`DecideEarlierFirst`), the human
    /// allows the first message, and Continue again.
    OrderedContinue {
        a: usize,
        b: usize,
    },
    /// `SetModerator` (section 13.4): an add in a room with no moderator,
    /// else a replace. `during_turn`: a turn of the moderator runs. `twice`:
    /// a second replace before `NewSession`. `advance`: then the clock
    /// passes a step (the new deadline of each waiting message).
    SetModerator {
        during_turn: bool,
        twice: bool,
        advance: Option<u8>,
    },
    /// The supervisor starts the session of the moderator after a replace
    /// (section 10.2, step 4): the old turn ends, the old row ends, a new
    /// row opens with the `replace_count` of the member, and the actor
    /// claims.
    NewSession,
    /// The stored state of the moderator: 0 `error`, 1 `held`, 2 `idle`.
    ModeratorDown {
        state: u8,
    },
    /// The session of the moderator claims (also one that was replaced).
    OldSessionClaim,
    /// The session of the moderator decides an undecided message.
    OldSessionDecide {
        pick: u8,
        choice: Choice,
    },
    /// The session of the moderator sends.
    OldSessionSend {
        to: Vec<To>,
    },
    /// The session of the moderator finishes the turn that it had.
    OldSessionFinish {
        outcome: Outcome,
    },
    /// With `send` a gated send first, then a claim of the moderator with no
    /// finish: the next operations meet an `in_turn` gate delivery (review
    /// of PR #423, P2-5). `then` picks a command that meets it at once:
    /// Pause and Resume, Close and Reopen, a remove (two of six), a crash,
    /// or Pause.
    ModeratorClaim {
        send: bool,
        then: Option<(u8, u8)>,
    },
    /// A gated send, a claim of the moderator, `SetModerator`, then the
    /// finish of the old turn with `outcome`, or with `None` a crash and
    /// `recover` (invariant 10 with each outcome; review of PR #423,
    /// P2-2).
    ReplaceInTurn {
        outcome: Option<Outcome>,
    },
    /// The refused resend of section 5.1: a gated send that the human
    /// refuses, the same body to the same members after the duplicate
    /// window (`RefusedBefore`), then after more than one hour (accepted).
    /// Review of PR #423, P2-3.
    RefusedResend {
        reason: bool,
    },
    /// A gated send, then three turns of the moderator that end with a
    /// counted retry: the gate delivery fails and its message goes to
    /// `needs_human`. With `crash`, two such turns, a claim, then a crash:
    /// `recover` fails it at its last attempt. Review of PR #423, P2-4.
    CountedTurns {
        crash: bool,
    },
}

/// One step of `Op2::ModeratorTurn`: the moderator (or with `human` the
/// human) decides the item `pick` of the batch with `choice`, or does
/// nothing.
#[derive(Debug, Clone)]
struct Step5 {
    human: bool,
    pick: u8,
    choice: Option<Choice>,
}

/// A command with two writes, for `Op2::Split`, and (issue 5.2) a write that
/// fails inside each transaction of the gate. The flag of the command makes
/// that write fail, then the hub crashes (`SPLIT_TRIGGERS`).
#[derive(Debug, Clone)]
enum Split {
    /// The close proposal of the moderator, and the write of the proposal
    /// fails after its message.
    ProposeClose,
    /// A gate decision (`CrashInDecide`): the change of the state fails
    /// after the decision row, the decision notice and the deliveries.
    Decide {
        by: Caller,
        pick: u8,
        choice: Choice,
    },
    /// `SetModerator` (`CrashInSetModerator`): its room event fails after
    /// the member row and the gate deliveries.
    SetModerator,
    /// A turn of the moderator with no decision, then a second one whose
    /// finish (`CrashInFinish`) fails at the change of a message to
    /// `needs_human`, after the change of its gate delivery.
    Finish { outcome: Outcome },
    /// The clock passes the time limit, and the change to `needs_human`
    /// (`CrashInEscalate`) fails.
    Escalate,
    /// The start of the room of an earlier version: the step of section
    /// 13.8 fails.
    Convert,
    /// The start of the room of an earlier version: the replace of section
    /// 13.6 fails at its room event, after the step of section 13.8.
    Upgrade,
}

impl Split {
    /// The flag of `SPLIT_TRIGGERS` that fails the write.
    fn flag(&self) -> &'static str {
        match self {
            Self::ProposeClose => "close_proposal",
            Self::Decide { .. } => "decide",
            Self::SetModerator | Self::Upgrade => "set_moderator",
            Self::Finish { .. } | Self::Escalate => "needs_human",
            Self::Convert => "convert",
        }
    }
}

/// M5 (issue 5.2): the room of a case.
#[derive(Debug, Clone)]
enum Start5 {
    /// A new room of M5: the hub makes it with its moderator.
    Moderated,
    /// A room of an earlier version with no moderator (section 13.5), with
    /// the earlier messages.
    NoModerator { earlier: Vec<Earlier> },
    /// A room of an earlier version with a moderator of M2 (section 13.6),
    /// with the earlier messages, and a write of the upgrade that fails at
    /// the first start (`Split::Convert` or `Split::Upgrade`).
    EarlierModerator {
        earlier: Vec<Earlier>,
        split: Option<Split>,
    },
}

/// A message of an earlier version (`tests/common/earlier.rs`, the routing
/// of M2). `state` sets its delivery to the moderator (or to the agent): 0
/// `pending`, 1 `in_turn`, 2 `done`, 3 `failed`.
#[derive(Debug, Clone, Copy)]
enum Earlier {
    /// The human to nobody: `needs_routing` with a delivery to the moderator
    /// of M2. With no moderator: `needs_human` with no delivery, as in a room
    /// that lost its moderator. Section 13.8 changes it to `addressed` or
    /// `stored_only`.
    HumanToNobody { state: u8 },
    /// An agent to nobody: `needs_routing` with a gate delivery to the
    /// moderator of M2, or `needs_human` with no moderator.
    AgentToNobody { agent: u8, state: u8 },
    /// The human to an agent: `addressed`.
    HumanToAgent { agent: u8 },
}

/// A case of the M2, M3, M4 and M5 tests. `agents`: the count of agents that
/// are not the moderator. The moderator is the last agent, but in a room
/// with no moderator (`Start5::NoModerator`).
#[derive(Debug, Clone)]
struct Case2 {
    agents: usize,
    settings: SettingsPick,
    ops: Vec<Op2>,
    /// M5: the room of the case. The M2, M3 and M4 tests use
    /// `Start5::Moderated`.
    start: Start5,
}

fn settings_pick() -> impl Strategy<Value = SettingsPick> {
    (
        any::<u8>(),
        any::<u8>(),
        any::<u8>(),
        any::<u8>(),
        any::<bool>(),
        any::<bool>(),
        any::<u8>(),
        any::<u8>(),
    )
        .prop_map(
            |(
                depth_cap,
                turns,
                concurrent,
                budget,
                duplicate,
                short_timeout,
                waiting,
                moderator,
            )| {
                SettingsPick {
                    depth_cap,
                    turns,
                    concurrent,
                    budget,
                    duplicate,
                    short_timeout,
                    waiting,
                    moderator,
                }
            },
        )
}

/// A gate decision with names from `name`.
fn choice(name: impl Strategy<Value = To> + 'static) -> impl Strategy<Value = Choice> {
    prop_oneof![
        3 => Just(Choice::Allow),
        2 => (vec(name, 1..=2), proptest::bool::weighted(0.85))
            .prop_map(|(to, reason)| Choice::Redirect { to, reason }),
        2 => proptest::bool::weighted(0.85).prop_map(|reason| Choice::Refuse { reason }),
    ]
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
            0..M2_MAX_AGENTS + 2,
            vec(name(), 0..=2),
            outcome.clone(),
            proptest::option::weighted(
                0.6,
                (any::<u8>(), proptest::option::weighted(0.8, choice(name()))),
            ),
        )
            .prop_map(|(agent, to, outcome, decide)| Op2::Turn { agent, to, outcome, decide }),
        4 => (agent(), outcome, vec(any::<u8>(), 1..=2))
            .prop_map(|(agent, outcome, picks)| Op2::Finish { agent, outcome, picks }),
        4 => (caller, any::<u8>(), proptest::bool::weighted(0.85), choice(name()))
            .prop_map(|(by, pick, undecided, choice)| Op2::Decide { by, pick, undecided, choice }),
        3 => (any::<u8>(), proptest::bool::weighted(0.95))
            .prop_map(|(pick, capped)| Op2::Continue { pick, capped }),
        2 => proposer.prop_map(|by| Op2::ProposeClose { by }),
        2 => proptest::bool::weighted(0.6).prop_map(|accept| Op2::AnswerClose { accept }),
        3 => action.prop_map(Op2::Room),
        1 => agent().prop_map(|agent| Op2::Remove { agent }),
        1 => settings_pick().prop_map(Op2::Settings),
        2 => any::<u8>().prop_map(Op2::Advance),
        1 => Just(Op2::Crash),
        1 => Just(Op2::Split(Split::ProposeClose)),
        // The updater (`docs/design-updater.md`, section 7.1).
        2 => any::<bool>().prop_map(|on| Op2::Hold { on }),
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
        settings_pick(),
        vec(prop_oneof![3 => op2(), 1 => m3_op(), 4 => m4_op()], 1..=40),
    )
        .prop_map(|(agents, settings, ops)| Case2 {
            agents,
            settings,
            ops,
            start: Start5::Moderated,
        })
}

/// #286: the M2 operations and the M3 operations, interleaved.
fn case3() -> impl Strategy<Value = Case2> {
    (
        2..=M2_MAX_AGENTS,
        settings_pick(),
        vec(prop_oneof![3 => op2(), 2 => m3_op()], 1..=40),
    )
        .prop_map(|(agents, settings, ops)| Case2 {
            agents,
            settings,
            ops,
            start: Start5::Moderated,
        })
}

fn case2() -> impl Strategy<Value = Case2> {
    (2..=M2_MAX_AGENTS, settings_pick(), vec(op2(), 1..=40)).prop_map(|(agents, settings, ops)| {
        Case2 {
            agents,
            settings,
            ops,
            start: Start5::Moderated,
        }
    })
}

/// M5 (issue 5.2): one step of a turn of the moderator.
fn step5() -> impl Strategy<Value = Step5> {
    let name = prop_oneof![
        6 => (0..M2_MAX_AGENTS + 1).prop_map(To::Agent),
        1 => Just(To::Human),
        1 => Just(To::All),
    ];
    (
        proptest::bool::weighted(0.25),
        any::<u8>(),
        proptest::option::weighted(0.8, choice(name)),
    )
        .prop_map(|(human, pick, choice)| Step5 {
            human,
            pick,
            choice,
        })
}

/// M5 (issue 5.2): the operations of section 19.1.
fn m5_op() -> impl Strategy<Value = Op2> {
    let agent = || 0..M2_MAX_AGENTS + 1;
    let name = || {
        prop_oneof![
            6 => (0..M2_MAX_AGENTS + 1).prop_map(To::Agent),
            1 => Just(To::Human),
            1 => Just(To::All),
        ]
    };
    let outcome = || {
        prop_oneof![
            4 => Just(Outcome::Done),
            2 => Just(Outcome::CountedRetry),
            1 => Just(Outcome::UncountedRetry),
        ]
    };
    let split = prop_oneof![
        3 => (
            prop_oneof![1 => Just(Caller::Human), 1 => Just(Caller::Moderator)],
            any::<u8>(),
            choice(name()),
        )
            .prop_map(|(by, pick, choice)| Split::Decide { by, pick, choice }),
        2 => Just(Split::SetModerator),
        // The finish fails only when it sends a message to `needs_human`:
        // mostly `Done` (review of PR #423, P2-1).
        4 => prop_oneof![4 => Just(Outcome::Done), 1 => Just(Outcome::CountedRetry)]
            .prop_map(|outcome| Split::Finish { outcome }),
        2 => Just(Split::Escalate),
    ];
    prop_oneof![
        8 => (agent(), vec(name(), 0..=3), proptest::option::weighted(0.2, any::<u8>()))
            .prop_map(|(from, to, reply_to)| Op2::GatedSend { from, to, reply_to }),
        2 => (8..=15u8, proptest::bool::weighted(0.8), vec(step5(), 0..=12))
            .prop_map(|(count, plain, steps)| Op2::Burst { count, plain, steps }),
        6 => (
            vec(step5(), 0..=5),
            proptest::option::weighted(0.5, any::<u8>()),
            outcome(),
        )
            .prop_map(|(steps, advance, outcome)| Op2::ModeratorTurn { steps, advance, outcome }),
        2 => Just(Op2::UndecidedTurns),
        3 => (agent(), agent()).prop_map(|(a, b)| Op2::OrderedContinue { a, b }),
        3 => (
            proptest::bool::weighted(0.4),
            proptest::bool::weighted(0.25),
            proptest::option::weighted(0.5, any::<u8>()),
        )
            .prop_map(|(during_turn, twice, advance)| Op2::SetModerator { during_turn, twice, advance }),
        2 => Just(Op2::NewSession),
        1 => (0..3u8).prop_map(|state| Op2::ModeratorDown { state }),
        2 => Just(Op2::OldSessionClaim),
        2 => (any::<u8>(), choice(name()))
            .prop_map(|(pick, choice)| Op2::OldSessionDecide { pick, choice }),
        2 => vec(name(), 0..=2).prop_map(|to| Op2::OldSessionSend { to }),
        2 => outcome().prop_map(|outcome| Op2::OldSessionFinish { outcome }),
        3 => split.prop_map(Op2::Split),
        5 => (
            proptest::bool::weighted(0.6),
            proptest::option::weighted(0.6, (0..6u8, any::<u8>())),
        )
            .prop_map(|(send, then)| Op2::ModeratorClaim { send, then }),
        5 => prop_oneof![
            1 => Just(Some(Outcome::Done)),
            1 => Just(Some(Outcome::CountedRetry)),
            1 => Just(Some(Outcome::UncountedRetry)),
            2 => Just(None),
        ]
        .prop_map(|outcome| Op2::ReplaceInTurn { outcome }),
        2 => any::<bool>().prop_map(|reason| Op2::RefusedResend { reason }),
        3 => any::<bool>().prop_map(|crash| Op2::CountedTurns { crash }),
    ]
}

/// M5 (issue 5.2): the earlier messages of a room of an earlier version.
fn earlier(moderator: bool) -> impl Strategy<Value = Vec<Earlier>> {
    let one = prop_oneof![
        2 => (0..4u8).prop_map(|state| Earlier::HumanToNobody { state }),
        3 => (any::<u8>(), 0..4u8).prop_map(|(agent, state)| Earlier::AgentToNobody { agent, state }),
        1 => any::<u8>().prop_map(|agent| Earlier::HumanToAgent { agent }),
    ];
    // A failed write of section 13.8 needs a message of the human that
    // waits, so a room of a moderator of M2 always has one.
    vec(one, 0..=5).prop_map(move |mut rows| {
        if moderator
            && !rows
                .iter()
                .any(|row| matches!(row, Earlier::HumanToNobody { .. }))
        {
            rows.push(Earlier::HumanToNobody { state: 0 });
        }
        rows
    })
}

/// M5 (issue 5.2): the room of a case. Half of the rooms are rooms of an
/// earlier version: no moderator (rule 7, then `SetModerator` adds one), or
/// a moderator of M2 that the hub replaces at its first start.
fn start5() -> impl Strategy<Value = Start5> {
    prop_oneof![
        2 => Just(Start5::Moderated),
        2 => earlier(false).prop_map(|earlier| Start5::NoModerator { earlier }),
        2 => (
            earlier(true),
            proptest::option::weighted(
                0.6,
                prop_oneof![3 => Just(Split::Convert), 2 => Just(Split::Upgrade)],
            ),
        )
            .prop_map(|(earlier, split)| Start5::EarlierModerator { earlier, split }),
    ]
}

/// M5 (issue 5.2): the M2 operations and the M5 operations, interleaved.
fn case5() -> impl Strategy<Value = Case2> {
    (
        2..=M2_MAX_AGENTS,
        settings_pick(),
        vec(prop_oneof![2 => op2(), 3 => m5_op()], 1..=40),
        start5(),
    )
        .prop_map(|(agents, settings, ops, start)| Case2 {
            agents,
            settings,
            ops,
            start,
        })
}

// ----- The M2 model -----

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
    /// M5: `ModeratorSet` or `EarlierModeratorReplaced` (section 5.5: the
    /// wait of each message starts again at it).
    ModeratorSet,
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
    /// No pending delivery, a closed room, or a removed member.
    Nothing,
    Paused,
    /// The turn budget is used: the claim pauses the room.
    PauseRoom,
    Busy,
    TurnLimit(UnixMillis),
    Open,
    /// The updater (`docs/design-updater.md`, section 7.1): the hold on new
    /// work holds the claim (`Held(AppUpdate)`).
    AppUpdate,
}

#[derive(Debug)]
struct Model2 {
    /// The messages, the deliveries and the decisions of the room.
    gate: GateModel,
    settings: RoomSettings,
    state: RoomState,
    pause_reason: Option<PauseReason>,
    turns_used: u32,
    close_proposal: Option<Seq>,
    open: Vec<VecDeque<Open2>>,
    last_turn_depth: Vec<Option<u32>>,
    turns: Vec<Turn2>,
    events: Vec<RoomEv>,
    deadlines: BTreeMap<Seq, UnixMillis>,
    /// The updater (`docs/design-updater.md`, section 7.1): the hold on new
    /// work of the hub is on. Only the hub memory has it: a crash ends it.
    hold: bool,
    /// The gate items whose time limit passed during the hold, with the
    /// timeout of the room at that time. At "off" each one gets the deadline
    /// "off plus the timeout".
    parked: BTreeMap<Seq, UnixMillis>,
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
    /// M5 (`docs/design-m5.md`, sections 11.3 and 12.3): `roster_rev` of the
    /// room, and `roster_at`, the role and the prompt of each agent.
    roster_rev: u32,
    roster_at: Vec<u32>,
    roles: Vec<String>,
    prompts: Vec<String>,
    /// Issue #428 (review of PR #430): the stored description of each
    /// agent, as `stored_about` of the hub gives it.
    abouts: Vec<String>,
    /// M5 (issue 5.2): `seen.roster` of each agent, as the rules of
    /// design-m2 7.1, design-m3 8.5 and `docs/design-m5.md`, section 13.4
    /// give it. The roster delta of a batch reads it.
    seen_roster: Vec<u32>,
    /// M5 (issue 5.2): `members.replace_count` of each agent (section
    /// 10.2).
    replace_count: Vec<u32>,
    /// The place of the human in the order of the inserts: the count of
    /// agents that the room had at its create. Each later agent comes after
    /// the human.
    human_at: usize,
    /// M5 (issue 5.2): `members.joined_seq` of each agent: 0 at the create,
    /// the next `seq` at an add and at a set of the moderator. The roster
    /// order is `joined_seq`, then the order of the inserts.
    joined: Vec<Seq>,
    now: UnixMillis,
    inputs: u64,
}

impl Model2 {
    fn n(&self) -> usize {
        self.gate.n
    }

    fn removed(&self, agent: usize) -> bool {
        self.gate.removed[agent]
    }

    fn timeout(&self) -> UnixMillis {
        UnixMillis::from(self.settings.routing_timeout_secs) * SECOND
    }

    /// The members with an `in_turn` delivery: the turn slots of the room.
    fn slots(&self) -> BTreeSet<usize> {
        self.gate
            .deliveries
            .iter()
            .filter(|(_, del)| del.state == DeliveryState::InTurn)
            .map(|((_, recipient), _)| *recipient)
            .collect()
    }

    /// PRD 7.1: 0 for the human. For an agent: 1 plus the highest depth of
    /// its `in_turn` deliveries, else of its last delivery turn, else 1.
    fn depth_of(&self, from: Who) -> u32 {
        match from {
            Who::Human => 0,
            Who::Agent(agent) => {
                1 + self
                    .gate
                    .in_turn(agent)
                    .iter()
                    .map(|(seq, _)| self.gate.msg(*seq).depth)
                    .max()
                    .or(self.last_turn_depth[agent])
                    .unwrap_or(0)
            }
        }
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

    /// The gate of a claim of the agent (`docs/design-m2.md`, section 5.5):
    /// the room state, the budget, the turn rate, the concurrency. M5
    /// (`docs/design-m5.md`, section 16): the moderator has its own turn
    /// rate and no concurrency limit, and the other agents do not count its
    /// turn slot. The budget counts each slot.
    fn claim_gate(&self, agent: usize) -> Gate {
        if self.removed(agent) || self.gate.pending_count(agent) == 0 {
            return Gate::Nothing;
        }
        match self.state {
            RoomState::Closed => return Gate::Nothing,
            // The updater: the hold on new work comes before each other rule
            // of a room that is not closed.
            _ if self.hold => return Gate::AppUpdate,
            RoomState::Paused => return Gate::Paused,
            RoomState::Running => {}
        }
        let moderator = self.gate.moderator == Some(agent);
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
        let limit = if moderator {
            self.settings.moderator_turns_per_hour
        } else {
            self.settings.turns_per_agent_per_hour
        };
        // Issue #447: `None` is no limit.
        if let Some(limit) = limit.map(|limit| usize::try_from(limit).unwrap())
            && starts.len() >= limit
        {
            return Gate::TurnLimit(starts[starts.len() - limit] + HOUR);
        }
        if moderator {
            return Gate::Open;
        }
        let others = slots
            .iter()
            .filter(|slot| **slot != agent && self.gate.moderator != Some(**slot))
            .count();
        if self
            .settings
            .concurrent_turns
            .is_some_and(|limit| others >= usize::try_from(limit).unwrap())
        {
            return Gate::Busy;
        }
        Gate::Open
    }

    /// The deadline of an undecided message after a restart, a reopen or a
    /// new timeout (`docs/design-m2.md`, section 5.4, `wait_deadline`).
    fn wait_deadline(&self, seq: Seq) -> UnixMillis {
        // The latest start wins: the post, the last Continue of the message,
        // or the last set of the moderator (section 5.5).
        let mut start = self.gate.msg(seq).created_at;
        let mut after = None;
        for (index, event) in self.events.iter().enumerate() {
            let starts = matches!(event.kind, Ev::ModeratorSet) || event.kind == Ev::Continued(seq);
            if starts && event.at >= start {
                start = event.at;
                after = Some(index);
            }
        }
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
                Ev::Continued(_) | Ev::ModeratorSet => {}
            }
        }
        start + self.timeout() + closed_time
    }

    /// The deadlines of the room again: each `needs_routing` message. With
    /// no active moderator each one is due now.
    fn rearm(&mut self) {
        // The updater: the new deadlines replace the parked items. A new
        // deadline that passed is parked again at the next timer step.
        self.parked.clear();
        let has_moderator = self.gate.active_moderator().is_some();
        let seqs: Vec<Seq> = (1..=self.gate.len())
            .filter(|seq| self.gate.msg(*seq).routing == RoutingState::NeedsRouting)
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
    /// still `needs_routing` goes to `needs_human` with the room event
    /// `RoutingEscalated` (`docs/design-m5.md`, section 5.5). Nothing
    /// changes in a closed room.
    fn fire_due(&mut self) {
        let due: Vec<Seq> = self
            .deadlines
            .iter()
            .filter(|(_, at)| **at <= self.now)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in due {
            self.deadlines.remove(&seq);
            if self.state != RoomState::Closed {
                // The updater (`docs/design-updater.md`, section 7.1): during
                // the hold the moderator is held, so its item does not go to
                // the human. A room with no moderator escalates as before.
                if self.hold && self.gate.active_moderator().is_some() {
                    self.parked.insert(seq, self.timeout());
                    continue;
                }
                self.gate.escalate(seq, true);
            }
        }
    }

    /// The updater (`docs/design-updater.md`, section 7.1): the answer of
    /// `SetUpdateHold` for this room, as (member, state): each active agent
    /// with an `in_turn` delivery or a working stored state, in a room that
    /// is not closed. An agent with only `in_turn` rows shows `running`.
    fn working(&self, names: &[String]) -> Vec<(String, String)> {
        // A closed room is not in the answer (review of PR #545, P3-4).
        if self.state == RoomState::Closed {
            return Vec::new();
        }
        let slots = self.slots();
        let mut working: Vec<(String, String)> = self
            .active_agents()
            .into_iter()
            .filter_map(|agent| {
                let state = self.agent_state[agent].as_str();
                let works =
                    ["starting", "running", "needs_approval", "compacting"].contains(&state);
                (works || slots.contains(&agent)).then(|| {
                    let shown = if works { state } else { "running" };
                    (names[agent].clone(), shown.to_owned())
                })
            })
            .collect();
        working.sort();
        working
    }

    fn event(&mut self, kind: Ev) {
        self.events.push(RoomEv {
            kind,
            at: self.now,
            at_seq: self.gate.len(),
        });
    }

    fn active_agents(&self) -> Vec<usize> {
        (0..self.n())
            .filter(|agent| !self.removed(*agent))
            .collect()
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
    /// M5: `sessions.replace_count` (section 10.2).
    replace_count: u32,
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

/// One decision row, with names for the members: seq, decided by, action,
/// to, note, notice seq.
type DecisionRow = (
    Seq,
    String,
    String,
    Vec<String>,
    Option<String>,
    Option<Seq>,
);

#[derive(Debug, PartialEq, Eq)]
struct Rows {
    room: (String, Option<String>, Seq, u32, Option<Seq>),
    /// Name, state, removed.
    members: Vec<(String, String, bool)>,
    messages: Vec<MsgRow>,
    deliveries: Vec<DelRow>,
    /// Seq, decided by, action, to, note, notice seq.
    decisions: Vec<DecisionRow>,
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
    /// M5: the count of `SetModerator` calls, for a new prompt in each.
    moderator_prompts: u32,
    /// M5: the drain lets the moderator decide first (half of the cases).
    moderator_first: bool,
}

impl Runner2 {
    async fn start(case: &Case2) -> Self {
        let start = SystemClock.now();
        let clock = Arc::new(ManualClock::new(start));
        let h = Harness::open_with(Arc::clone(&clock)).await;
        h.rec.any_wake.store(true, Ordering::Relaxed);
        let mut names: Vec<String> = (0..case.agents).map(|index| format!("a{index}")).collect();
        let settings = settings_of(case.settings);
        // M5 (issue 5.2): a room of an earlier version has the rows of the
        // M4 hub (`tests/common/earlier.rs`), with no moderator or with a
        // moderator of M2.
        let moderated = !matches!(case.start, Start5::NoModerator { .. });
        let (room, human, agents) = match case.start {
            Start5::Moderated => h.room_with(ROOM_NAME, &names, settings).await,
            _ => h.earlier_room(ROOM_NAME, &names, settings, moderated).await,
        };
        if moderated {
            names.push(MODERATOR_NAME.to_owned());
        }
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
        let mut raw = raw_connection(&h.path).await;
        // The moderator is the last agent.
        let n = agents.len();
        let roster_rev: i64 = sqlx::query_scalar("SELECT roster_rev FROM rooms WHERE id = ?")
            .bind(room.as_str())
            .fetch_one(&mut raw)
            .await
            .unwrap();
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
                        replace_count: 0,
                    }]
                })
                .collect(),
            adopt: vec![None; n],
            ..Model3::default()
        };
        let mut roles = vec!["worker".to_owned(); n];
        if moderated {
            roles[n - 1] = "moderator".to_owned();
        }
        let roster_rev = u32::try_from(roster_rev).unwrap();
        let model = Model2 {
            gate: GateModel::new(n, moderated.then_some(n - 1)),
            settings,
            state: RoomState::Running,
            pause_reason: None,
            turns_used: 0,
            close_proposal: None,
            open: vec![VecDeque::new(); n],
            last_turn_depth: vec![None; n],
            turns: Vec::new(),
            events: Vec::new(),
            deadlines: BTreeMap::new(),
            hold: false,
            parked: BTreeMap::new(),
            waiters: VecDeque::new(),
            agent_state: vec![String::new(); n],
            // The supervisor starts each actor, and each one claims.
            armed: vec![true; n],
            timer: vec![None; n],
            // The agents of a new room have `roster_at = 0`, and `seen` of
            // the revisions of the room.
            roster_rev,
            roster_at: vec![0; n],
            roles,
            prompts: vec![String::new(); n],
            abouts: vec![String::new(); n],
            seen_roster: vec![roster_rev; n],
            replace_count: vec![0; n],
            human_at: n,
            joined: vec![0; n],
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
            moderator_prompts: 0,
            moderator_first: case.ops.len().is_multiple_of(2),
        };
        // M5 (issue 5.2): the earlier messages, then the first start of the
        // hub on M5.
        match &case.start {
            Start5::Moderated => {}
            Start5::NoModerator { earlier } => runner.earlier_start(earlier, None).await,
            Start5::EarlierModerator { earlier, split } => {
                runner.earlier_start(earlier, split.as_ref()).await;
            }
        }
        // The state of each agent row after the creation of a new room. The
        // model of a room of an earlier version has it from its start.
        if matches!(case.start, Start5::Moderated) {
            let rows = runner.read_rows().await;
            runner.model.agent_state = rows
                .members
                .iter()
                .filter(|(name, _, _)| name != HUMAN_MEMBER_NAME)
                .map(|(_, state, _)| state.clone())
                .collect();
        }
        runner.h.rec.take_seen();
        runner.check(&[]).await;
        runner
    }

    fn n(&self) -> usize {
        self.model.n()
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
        #[allow(clippy::type_complexity)]
        let decisions: Vec<(Seq, String, String, String, Option<String>, Option<Seq>)> =
            sqlx::query_as(
                "SELECT seq, decided_by, action, to_json, note, notice_seq \
                 FROM routing_decisions WHERE room_id = ? ORDER BY seq",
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
                .map(|(seq, by, action, to, note, notice)| {
                    (seq, self.name_of_id(&by), action, ids(&to), note, notice)
                })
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
                    model.gate.removed[agent],
                )
            })
            .collect();
        members.push((HUMAN_MEMBER_NAME.to_owned(), "idle".to_owned(), false));
        members.sort();
        let mut deliveries: Vec<DelRow> = model
            .gate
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
                model.gate.len() + 1,
                model.turns_used,
                model.close_proposal,
            ),
            members,
            messages: model
                .gate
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
                .gate
                .messages
                .iter()
                .enumerate()
                .filter_map(|(index, message)| {
                    message.decision.as_ref().map(|decision| {
                        (
                            Seq::try_from(index).unwrap() + 1,
                            self.name(decision.by),
                            decision.action.as_str().to_owned(),
                            decision.to.iter().map(|who| self.name(*who)).collect(),
                            decision.note.clone(),
                            decision.notice,
                        )
                    })
                })
                .collect(),
            turns,
        }
    }

    /// The rows of the store are the rows of the model, and the checks of
    /// issue #229 and of the gate hold.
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
        // M5: the invariants of the gate (`docs/design-m5.md`, section
        // 19.1) and its room events.
        let gate = GateRows::read(&mut self.raw, &self.room).await;
        check_gate_rows(&gate, false, &self.step);
        check_gate_events(&gate, &self.model.gate, &self.step);
    }

    /// The effects of the operation: the problems of the hooks, the wakes
    /// and the last pending count of each member. `needs_human_before`: the
    /// count of `needs_human` of the model before the timer of the
    /// operation.
    fn check_effects(&mut self, wakes: Vec<usize>, needs_human_before: u32) {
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
        let mut states = Vec::new();
        let mut events = Vec::new();
        let decided = self.model.gate.decision_count();
        for seen in self.h.rec.take_seen() {
            match seen {
                Seen::Urgent { member, pending } => {
                    // Design-m4 7.4: after the commit of the post, and after
                    // the wakes of the same post. Only an urgent post calls
                    // `urgent`, and its message is the last one of the model.
                    let name = self.name_of_id(&member.0);
                    let seq = self.model.gate.len();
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
                    needs_human,
                } => {
                    // The wake comes after the last commit of its command
                    // (review of PR #261, P3-4): the store holds the rows of
                    // the model after the operation.
                    let name = self.name_of_id(&member.0);
                    let Who::Agent(agent) = self.who(&member.0) else {
                        panic!("{}: a wake of the human", self.step);
                    };
                    let at_wake = (next_seq, pending, decisions, needs_human);
                    let after = (
                        self.model.gate.len() + 1,
                        self.model.gate.pending_count(agent),
                        decided,
                        needs_human_before,
                    );
                    assert_eq!(
                        at_wake, after,
                        "{}: at the wake of {name} the store has (next_seq, pending count, decisions, needs_human count) {at_wake:?}, not the values after the commit {after:?}",
                        self.step
                    );
                    seen_wakes.push(member);
                }
                Seen::Pending { member, count } => {
                    last_pending.insert(member, count);
                }
                Seen::Appended {
                    room, seq, routing, ..
                } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                    states.push((seq, routing));
                }
                Seen::GateEvent { room, event } => {
                    assert_eq!(room, self.room, "{}: an event of another room", self.step);
                    events.push(event);
                }
            }
        }
        check_appended_states(&states, &self.model.gate, &self.step);
        check_sent_events(&mut events, &mut self.model.gate, &self.step);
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
                self.model.gate.pending_count(agent),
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
            // M5 (invariant 8): a session that was replaced claims nothing;
            // the new session claims at its start (`Op2::NewSession`).
            if !self.model.open[agent].is_empty() || self.model.gate.replaced[agent] {
                continue;
            }
            let gate = self.model.claim_gate(agent);
            let claims = self.model.armed[agent] || self.model.timer[agent].is_some();
            let ok = match gate {
                Gate::Open | Gate::PauseRoom | Gate::TurnLimit(_) => claims,
                Gate::Busy => claims || self.model.waiters.contains(&agent),
                // The updater: the wake of "off" makes it claim.
                Gate::Nothing | Gate::Paused | Gate::AppUpdate => true,
            };
            assert!(
                ok,
                "{}: {} is idle with {} pending deliveries and the gate {gate:?}, but nothing makes it claim (no wake since its last claim)",
                self.step,
                self.names[agent],
                self.model.gate.pending_count(agent)
            );
        }
    }

    /// The end of each operation: a barrier command, so that the hub handled
    /// each due deadline (the timer goes before the next command), then the
    /// checks.
    async fn check(&mut self, wakes: &[usize]) {
        self.sync_replaced();
        self.h
            .hub
            .mark_read(self.room.clone(), 0)
            .await
            .unwrap_or_else(|error| panic!("{}: the barrier failed: {error:?}", self.step));
        // The wakes of the command come before the timer of the hub sends a
        // message to `needs_human`.
        let needs_human = self.model.gate.needs_human_count();
        self.model.fire_due();
        self.check_effects(wakes.to_vec(), needs_human);
        // #286: the actors that the hub stopped.
        self.stop_actors().await;
        self.check_rows().await;
        self.check_seen().await;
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
        let expected: Vec<Seq> = (1..=self.model.gate.len())
            .filter(|seq| self.model.gate.msg(*seq).urgent)
            .collect();
        assert_eq!(urgent, expected, "{}: the urgent messages", self.step);
        for agent in 0..self.n() {
            let mut items = BTreeSet::new();
            for open in &self.model.open[agent] {
                for seq in &open.items {
                    assert!(
                        !self.model.gate.msg(*seq).urgent || items.insert(*seq),
                        "{}: message {seq} is in two open batches of {}",
                        self.step,
                        self.names[agent]
                    );
                    assert!(
                        !open.urgent || self.model.gate.msg(*seq).urgent,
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
                let agent = match self.model.gate.active_moderator() {
                    Some(moderator) if *agent >= M2_MAX_AGENTS => moderator,
                    _ => agent % self.n(),
                };
                let before = self.model.open[agent].len();
                self.claim(agent, true).await;
                if self.model.open[agent].len() > before {
                    let input = self.model.open[agent].back().unwrap().id.clone();
                    if self.model.gate.moderator == Some(agent) {
                        self.moderate(agent, &input, decide.as_ref()).await;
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
                choice,
            } => {
                let by = self.caller(*by);
                self.decide(by, *pick, *undecided, choice).await;
            }
            Op2::Continue { pick, capped } => self.continue_message(*pick, *capped).await,
            Op2::ProposeClose { by } => match self.caller(*by) {
                Caller::Agent(agent) => self.propose_close(agent).await,
                // M5: a room with no moderator.
                Caller::Human | Caller::Moderator => self.check(&[]).await,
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
            Op2::Hold { on } => self.update_hold(*on).await,
            Op2::GatedSend { from, to, reply_to } => {
                let from = self.not_moderator(*from);
                self.send(Who::Agent(from), to, false, *reply_to, false)
                    .await;
            }
            Op2::Burst {
                count,
                plain,
                steps,
            } => self.burst(*count, *plain, steps).await,
            Op2::ModeratorTurn {
                steps,
                advance,
                outcome,
            } => self.moderator_turn(steps, *advance, *outcome).await,
            Op2::UndecidedTurns => {
                for turn in ["the first turn", "the second turn"] {
                    let step = self.step.clone();
                    self.step.push_str(&format!(": {turn}"));
                    self.moderator_turn(&[], None, Outcome::Done).await;
                    self.step = step;
                }
            }
            Op2::OrderedContinue { a, b } => self.ordered_continue(*a, *b).await,
            Op2::SetModerator {
                during_turn,
                twice,
                advance,
            } => {
                if *during_turn
                    && let Some(moderator) = self.model.gate.active_moderator()
                    && self.model.open[moderator].is_empty()
                {
                    self.step.push_str(": a turn of the moderator");
                    self.claim(moderator, true).await;
                }
                self.step.push_str(": the set");
                self.set_moderator().await;
                if *twice {
                    self.step.push_str(": the second replace");
                    self.set_moderator().await;
                }
                if let Some(step) = advance {
                    self.step.push_str(": the clock");
                    self.advance(STEPS[usize::from(*step) % STEPS.len()]).await;
                }
            }
            Op2::NewSession => self.new_session().await,
            Op2::ModeratorDown { state } => self.moderator_down(*state).await,
            Op2::OldSessionClaim => match self.model.gate.active_moderator() {
                Some(moderator) => self.claim(moderator, true).await,
                None => self.check(&[]).await,
            },
            Op2::OldSessionDecide { pick, choice } => match self.model.gate.active_moderator() {
                Some(moderator) => {
                    self.decide(Caller::Agent(moderator), *pick, true, choice)
                        .await;
                }
                None => self.check(&[]).await,
            },
            Op2::OldSessionSend { to } => match self.model.gate.active_moderator() {
                Some(moderator) => {
                    self.send(Who::Agent(moderator), to, false, None, false)
                        .await;
                }
                None => self.check(&[]).await,
            },
            Op2::ModeratorClaim { send, then } => self.moderator_claim(*send, *then).await,
            Op2::ReplaceInTurn { outcome } => self.replace_in_turn(*outcome).await,
            Op2::RefusedResend { reason } => self.refused_resend(*reason).await,
            Op2::CountedTurns { crash } => self.counted_turns(*crash).await,
            Op2::OldSessionFinish { outcome } => match self.model.gate.active_moderator() {
                Some(moderator) if !self.model.open[moderator].is_empty() => {
                    let inputs: Vec<String> = self.model.open[moderator]
                        .iter()
                        .map(|open| open.id.clone())
                        .collect();
                    self.finish(moderator, inputs, *outcome).await;
                }
                _ => self.check(&[]).await,
            },
        }
    }

    /// `Op2::Split`: the flag of the command makes its second write fail,
    /// the command runs with that failure in the model, then the hub
    /// crashes. The database then holds the first write without the second,
    /// as a crash between the two commits does (issue #262). It is not an
    /// exact copy: the best-effort writes of the hub after the failed write
    /// stay. The close proposal answers the store error after its message.
    /// The flag stays set until the hub task stops, so that no retry of the
    /// hub makes the second write before the crash.
    async fn split(&mut self, split: &Split) {
        let Some(moderator) = self.model.gate.active_moderator() else {
            // M5: a room with no moderator. A set of the moderator can
            // fail; each other command of a split needs a moderator.
            if matches!(split, Split::SetModerator) {
                self.split_set_moderator().await;
                self.split_crash().await;
            } else {
                self.check(&[]).await;
            }
            return;
        };
        match split {
            Split::ProposeClose => {
                self.set_split_flag(Some(split.flag())).await;
                self.split = true;
                self.propose_close(moderator).await;
                self.split = false;
            }
            Split::Decide { by, pick, choice } => {
                self.split_decide(*by, *pick, choice).await;
            }
            Split::SetModerator => self.split_set_moderator().await,
            Split::Finish { outcome } => self.split_finish(*outcome).await,
            Split::Escalate => self.split_escalate().await,
            // Only the start of a room of an earlier version
            // (`Self::earlier_start`).
            Split::Convert | Split::Upgrade => {
                self.check(&[]).await;
                return;
            }
        }
        self.split_crash().await;
    }

    /// The end of a split: the hub crashes with the flag set, the flag goes,
    /// and the store opens again with `recover`.
    async fn split_crash(&mut self) {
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
            // A room with no moderator: the human decides.
            Caller::Moderator => match self.model.gate.active_moderator() {
                Some(moderator) => Caller::Agent(moderator),
                None => Caller::Human,
            },
            Caller::Agent(agent) => Caller::Agent(agent % self.n()),
        }
    }

    async fn advance(&mut self, by: UnixMillis) {
        self.clock.advance(by);
        self.model.now += by;
        self.check(&[]).await;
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
            .filter(|_| self.model.gate.len() > 0)
            .map(|pick| Seq::from(pick) % self.model.gate.len() + 1);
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
        // M5 (section 10.2): a session that was replaced sends nothing, before
        // each other check.
        if let Who::Agent(agent) = from
            && self.model.gate.replaced[agent]
        {
            error = err("SessionReplaced");
        } else if let Who::Agent(agent) = from
            && self.model.gate.removed[agent]
        {
            error = err("MemberNotFound");
        } else if self.model.state == RoomState::Closed {
            error = err("RoomClosed");
        }
        let resolved = match &error {
            Some(_) => Vec::new(),
            None => match self.model.gate.resolve(from, &entries) {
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
            let duplicate = self.model.gate.messages.iter().any(|message| {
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
        // M5: the rules of `docs/design-m5.md`, section 4.1, then the checks
        // of a gated message (section 5.1).
        let (mut routing, mut recipients) = if error.is_none() {
            match self.model.gate.route(from, &resolved, kind) {
                Ok(routed) => routed,
                Err(text) => {
                    error = Some(text);
                    (RoutingState::StoredOnly, Vec::new())
                }
            }
        } else {
            (RoutingState::StoredOnly, Vec::new())
        };
        let gated = matches!(
            routing,
            RoutingState::NeedsRouting | RoutingState::NeedsHuman
        );
        if error.is_none() && gated {
            error = self
                .model
                .gate
                .check_gated_post(
                    from,
                    &resolved,
                    &body,
                    self.model.settings.waiting_per_agent,
                    self.model.now,
                )
                .err();
        }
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
            && self.model.settings.depth_cap.is_some_and(|cap| depth > cap)
        {
            routing = RoutingState::Capped;
            recipients.clear();
        }
        let seq = self.model.gate.next_seq();
        // The receipt of section 5.1: a message that waits names nobody in
        // `delivered_to`, and tells why it waits. A capped message does not
        // wait.
        let waiting = match routing {
            RoutingState::NeedsRouting => Some(self.moderator_wait()),
            RoutingState::NeedsHuman => Some(WaitReason::NoModerator),
            _ => None,
        };
        let delivered: Vec<String> = if waiting.is_some() {
            Vec::new()
        } else {
            recipients
                .iter()
                .map(|agent| self.names[*agent].clone())
                .collect()
        };
        assert_eq!(
            (
                receipt.seq,
                receipt.delivered_to.clone(),
                receipt.to_human,
                receipt.waiting,
                receipt.notice_seq
            ),
            (
                seq,
                delivered,
                resolved.contains(&Who::Human),
                waiting,
                None
            ),
            "{}: the receipt (seq, delivered_to, to_human, waiting, notice_seq)",
            self.step
        );

        let created_at = self.created_at(seq).await;
        self.model.gate.commit(
            GateMsg {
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
            },
            &recipients,
        );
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
        // The model: the gate of the claim. A gate decision closed each
        // `pending` gate delivery of its message, so no claim closes one.
        let model = &mut self.model;
        model.armed[agent] = false;
        model.timer[agent] = None;
        let gate = model.claim_gate(agent);
        let held = |reason, until| Hold { reason, until };
        let expected = match gate {
            // The gate of the hub opens for a member with nothing pending
            // and in a closed room, so the member leaves `slot_waiters`. A
            // removed member does not reach the gate.
            Gate::Nothing => {
                if !model.gate.removed[agent] {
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
            // The updater: no room event, no queue, no change of the room.
            Gate::AppUpdate => Some(held(HoldReason::AppUpdate, None)),
        };
        // M5 (section 10.2): the claim of a session that was replaced passes
        // the gate and takes no row.
        let replaced = self.model.gate.replaced[agent];
        match (&answer, gate) {
            (Claim::Batch(batch), Gate::Open) if !replaced => {
                self.take_batch(agent, &input, batch, start, revs).await;
            }
            (Claim::Nothing, Gate::Nothing) => {}
            (Claim::Nothing, Gate::Open) if replaced => {}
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
        // M5 (`docs/design-m5.md`, section 5.2): the claim of the gate model.
        let claimed: Vec<Seq> = self.model.gate.claimable(agent);
        let seqs: Vec<Seq> = batch.items.iter().map(|item| item.seq).collect();
        assert_eq!(
            seqs, claimed,
            "{}: the batch of {}",
            self.step, self.names[agent]
        );
        let mut needs_routing = 0;
        for item in &batch.items {
            let message = self.model.gate.msg(item.seq);
            let name = |who: Who| self.name(who);
            let (label, body) = self.model.gate.item(agent, item.seq, &name);
            if matches!(label, ItemRouting::Waits { .. }) {
                needs_routing += 1;
            }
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
        // M5 (`docs/design-m5.md`, sections 11.3 and 12.3): the roster of a
        // batch has each active member in roster order, and the full prompt
        // of each other active agent that is new for the reader.
        assert_eq!(
            revs.current[0], self.model.roster_rev,
            "{}: roster_rev of the room",
            self.step
        );
        // The roster delta reads `seen.roster` of the model (issue 5.2), not
        // of the store.
        let seen_roster = self.model.seen_roster[agent];
        assert_eq!(
            batch.roster.is_some(),
            self.model.roster_rev > seen_roster,
            "{}: the batch of {} carries a roster (revision {}, seen.roster of the model {seen_roster})",
            self.step,
            self.names[agent],
            self.model.roster_rev
        );
        if let Some(roster) = &batch.roster {
            self.check_roster(agent, roster, seen_roster);
        }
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
        self.model.gate.claim(agent, input);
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

    /// The roster of a batch of `agent`, whose `seen.roster` is `seen`
    /// (`roster_entries` of `docs/design-m5.md`, section 12.3), in roster
    /// order: the members of the new room (the agents, the moderator, the
    /// human), then each added agent.
    fn check_roster(&self, agent: usize, roster: &[RosterEntry], seen: u32) {
        let model = &self.model;
        // Issue #428: each new entry has its description; only the
        // moderator gets the prompt.
        let reader_moderates = model.gate.moderator == Some(agent);
        let entry = |other: usize| {
            let changed = other != agent && model.roster_at[other] > seen;
            RosterEntry {
                about: changed.then(|| model.abouts[other].clone()),
                name: self.names[other].clone(),
                role: model.roles[other].clone(),
                kind: MemberKind::Agent,
                is_moderator: model.gate.moderator == Some(other),
                prompt: (changed && reader_moderates).then(|| model.prompts[other].clone()),
            }
        };
        let human = roster
            .iter()
            .find(|entry| entry.kind == MemberKind::Human)
            .unwrap_or_else(|| panic!("{}: the roster has no human", self.step));
        assert_eq!(human.prompt, None, "{}: a prompt of the human", self.step);
        // The roster order: `joined_seq`, then the order of the inserts (the
        // agents of the create, the human, then each added agent).
        let mut keyed: Vec<((Seq, usize), RosterEntry)> = model
            .gate
            .active_agents()
            .into_iter()
            .map(|other| {
                let insert = if other < model.human_at {
                    other
                } else {
                    other + 1
                };
                ((model.joined[other], insert), entry(other))
            })
            .collect();
        keyed.push(((0, model.human_at), human.clone()));
        keyed.sort_by_key(|(key, _)| *key);
        let expected: Vec<RosterEntry> = keyed.into_iter().map(|(_, entry)| entry).collect();
        assert_eq!(
            roster,
            expected.as_slice(),
            "{}: the roster of the batch of {} (seen.roster {seen})",
            self.step,
            self.names[agent]
        );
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
        if outcome == Outcome::Done && !self.model.gate.removed[agent] {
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

        // The gate model: the table of `docs/design-m5.md`, section 4.3.
        let model = &mut self.model;
        // `finish_revs` (design-m2 7.1, design-m3 8.5): the agent got its
        // inputs, so `seen.roster` rises to the highest roster revision that
        // they carried. It never moves back.
        if matches!(outcome, Outcome::Done | Outcome::CountedRetry)
            && let Some(rev) = carried.iter().filter_map(|parts| parts[0]).max()
        {
            model.seen_roster[agent] = model.seen_roster[agent].max(rev);
        }
        let finished = model.gate.finish(agent, &inputs, outcome, turn.as_deref());
        let named = &finished.named;
        let got = matches!(outcome, Outcome::Done | Outcome::CountedRetry);
        if got && let Some(depth) = named.iter().map(|seq| model.gate.msg(*seq).depth).max() {
            model.last_turn_depth[agent] = Some(depth);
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
        // After a retry with a pending delivery, and after a re-flag (section
        // 5.5), the hub wakes the member.
        let mut wakes = Vec::new();
        if (outcome != Outcome::Done && model.gate.pending_count(agent) > 0) || finished.reflagged {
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
    fn pick_seq(
        &self,
        pick: u8,
        prefer: impl Fn(&GateMsg) -> bool,
        preferred: bool,
    ) -> Option<Seq> {
        let len = self.model.gate.len();
        if len == 0 {
            return None;
        }
        let matching: Vec<Seq> = (1..=len)
            .filter(|seq| prefer(self.model.gate.msg(*seq)))
            .collect();
        if preferred && !matching.is_empty() {
            return Some(matching[usize::from(pick) % matching.len()]);
        }
        // Sometimes a seq after the last message.
        Some(Seq::from(pick) % (len + 1) + 1)
    }

    async fn decide(&mut self, by: Caller, pick: u8, undecided: bool, choice: &Choice) {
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
        self.decide_seq(by, seq, choice).await;
    }

    /// The turn of the moderator decides the gate items of its batch in
    /// `seq` order, as the moderator does through the bus: `allow`, but the
    /// item that `decide` picks gets its choice, or no decision. The rows of
    /// the items are `in_turn` at each decision.
    async fn moderate(&mut self, agent: usize, input: &str, decide: Option<&(u8, Option<Choice>)>) {
        let items: Vec<Seq> = self
            .model
            .gate
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == agent && del.needs_routing && del.input.as_deref() == Some(input)
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        let picked = decide
            .filter(|_| !items.is_empty())
            .map(|(pick, choice)| (items[usize::from(*pick) % items.len()], choice.clone()));
        for seq in items {
            let choice = match &picked {
                Some((at, choice)) if *at == seq => choice.clone(),
                _ => Some(Choice::Allow),
            };
            if let Some(choice) = choice {
                let step = self.step.clone();
                self.step.push_str(&format!(": the decision of {seq}"));
                self.decide_seq(Caller::Agent(agent), seq, &choice).await;
                self.step = step;
            }
        }
    }

    /// A gate decision (`docs/design-m5.md`, sections 5.3 and 5.4): the
    /// checks in their order, the receipt, then the rows, the wakes and the
    /// decision notice.
    async fn decide_seq(&mut self, by: Caller, seq: Seq, choice: &Choice) {
        let reason = match choice {
            Choice::Allow => None,
            Choice::Redirect { reason, .. } | Choice::Refuse { reason } => {
                reason.then(|| self.body("reason "))
            }
        };
        let names: Vec<String> = match choice {
            Choice::Redirect { to, .. } => to.iter().map(|to| self.to_name(*to)).collect(),
            _ => Vec::new(),
        };
        // `Self::caller` resolved `Moderator`.
        let caller = match by {
            Caller::Human | Caller::Moderator => Who::Human,
            Caller::Agent(agent) => Who::Agent(agent),
        };
        let answer = self
            .h
            .hub
            .decide(
                self.origin(caller),
                self.room.clone(),
                seq,
                decision_draft(choice, names, reason.clone()),
            )
            .await;
        let closed = self.model.state == RoomState::Closed;
        let now = self.model.now;
        let decided =
            match self
                .model
                .gate
                .decide(caller, seq, choice, reason.as_deref(), closed, now)
            {
                Ok(decided) => decided,
                Err(expected) => {
                    self.refused(answer, &expected).await;
                    return;
                }
            };
        let receipt = self.accepted(answer);
        let delivered: Vec<String> = decided
            .recipients
            .iter()
            .map(|agent| self.names[*agent].clone())
            .collect();
        assert_eq!(
            (
                receipt.seq,
                receipt.delivered_to.clone(),
                receipt.to_human,
                receipt.notice_seq,
                receipt.waiting
            ),
            (seq, delivered, decided.to_human, decided.notice, None),
            "{}: the receipt of the decision",
            self.step
        );
        if let Some(notice) = decided.notice {
            let (body, created_at): (String, UnixMillis) = sqlx::query_as(
                "SELECT body, created_at FROM messages WHERE room_id = ? AND seq = ?",
            )
            .bind(self.room.as_str())
            .bind(notice)
            .fetch_one(&mut self.raw)
            .await
            .unwrap();
            // The text of section 5.4, from the model (review of PR #423,
            // P3-1).
            let expected = self.notice_text(seq);
            assert_eq!(
                body, expected,
                "{}: the body of the decision notice {notice}",
                self.step
            );
            assert_eq!(created_at, now, "{}: created_at of the notice", self.step);
            self.model.gate.msg_mut(notice).body = expected;
        }
        let model = &mut self.model;
        model.deadlines.remove(&seq);
        model.parked.remove(&seq);
        // Each recipient and the sender of a delivered notice get one wake.
        let mut wakes = decided.recipients.clone();
        if decided.notice_delivered
            && let Who::Agent(sender) = model.gate.msg(seq).from
            && !wakes.contains(&sender)
        {
            wakes.push(sender);
        }
        // A delivery of the message that was `in_turn` (the gate delivery of
        // the moderator) can free a turn slot: each slot waiter gets a wake
        // too, also when it got one above.
        if decided.in_turn_before {
            wakes.extend(model.waiters.drain(..));
        }
        self.check(&wakes).await;
    }

    /// Continue (`docs/design-m5.md`, section 16).
    async fn continue_message(&mut self, pick: u8, capped: bool) {
        let Some(seq) = self.pick_seq(
            pick,
            |message| message.routing == RoutingState::Capped,
            capped,
        ) else {
            return;
        };
        self.continue_seq(seq).await;
    }

    /// Continue of message `seq`.
    async fn continue_seq(&mut self, seq: Seq) {
        let answer = self.h.hub.continue_message(self.room.clone(), seq).await;
        let closed = self.model.state == RoomState::Closed;
        let now = self.model.now;
        let continued = match self.model.gate.continue_capped(seq, closed, now) {
            Ok(continued) => continued,
            Err(expected) => {
                self.refused(answer, &expected).await;
                return;
            }
        };
        let receipt = self.accepted(answer);
        let waiting = match continued.routing {
            RoutingState::NeedsRouting => Some(self.moderator_wait()),
            RoutingState::NeedsHuman => Some(WaitReason::NoModerator),
            _ => None,
        };
        let delivered: Vec<String> = if waiting.is_some() {
            Vec::new()
        } else {
            continued
                .recipients
                .iter()
                .map(|agent| self.names[*agent].clone())
                .collect()
        };
        assert_eq!(
            (
                receipt.seq,
                receipt.delivered_to.clone(),
                receipt.notice_seq
            ),
            (seq, delivered, None),
            "{}: the receipt of Continue (allowed: {})",
            self.step,
            continued.allowed
        );
        let model = &mut self.model;
        model.event(Ev::Continued(seq));
        if continued.routing == RoutingState::NeedsRouting {
            let at = model.now + model.timeout();
            model.deadlines.insert(seq, at);
        }
        self.check(&continued.recipients).await;
    }

    /// Why a message in `needs_routing` waits (section 5.1): the stored
    /// state of the moderator.
    fn moderator_wait(&self) -> WaitReason {
        let moderator = self.model.gate.active_moderator().unwrap();
        if ["error", "held", "stopped"].contains(&self.model.agent_state[moderator].as_str()) {
            WaitReason::ModeratorUnavailable
        } else {
            WaitReason::Moderator
        }
    }

    async fn propose_close(&mut self, agent: usize) {
        let body = self.body("summary-");
        let answer = self
            .h
            .hub
            .propose_close(self.agents[agent].clone(), body.clone())
            .await;
        let model = &self.model;
        let error = if model.gate.replaced[agent] {
            Some("SessionReplaced".to_owned())
        } else if model.gate.removed[agent] {
            Some("MemberNotFound".to_owned())
        } else if model.gate.active_moderator() != Some(agent) {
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
        let seq = self.model.gate.len() + 1;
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
        self.model.gate.messages.push(GateMsg {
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
        model.parked.clear();
        model.event(Ev::Closed);
    }

    /// The updater (`docs/design-updater.md`, section 7.1): `SetUpdateHold`.
    /// "On" changes no row. "Off" gives each parked gate item the deadline
    /// "now plus the timeout" and wakes each active agent of a room that is
    /// not closed. A second "on" or "off" changes nothing. Each answer is the
    /// list of the agents that still work.
    async fn update_hold(&mut self, on: bool) {
        let answer = self.h.hub.set_update_hold(on).await;
        let working = self.accepted(answer);
        let model = &mut self.model;
        let mut wakes = Vec::new();
        if on {
            model.hold = true;
        } else if model.hold {
            model.hold = false;
            let now = model.now;
            for (seq, timeout) in std::mem::take(&mut model.parked) {
                model.deadlines.insert(seq, now + timeout);
            }
            if model.state != RoomState::Closed {
                wakes = model.active_agents();
            }
        }
        let mut got: Vec<(String, String)> = working
            .iter()
            .map(|member| {
                assert_eq!(
                    member.room, ROOM_NAME,
                    "{}: the room of {member:?}",
                    self.step
                );
                (member.member.clone(), member.state.as_str().to_owned())
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            self.model.working(&self.names),
            "{}: the agents that still work",
            self.step
        );
        self.check(&wakes).await;
    }

    async fn room_action(&mut self, action: RoomAction) {
        let answer = self.h.hub.set_room_state(self.room.clone(), action).await;
        // The updater (`docs/design-updater.md`, section 7.1): the hold on
        // new work refuses Resume and Reopen first.
        if self.model.hold && matches!(action, RoomAction::Resume | RoomAction::Reopen) {
            self.refused(answer, "AppUpdating").await;
            return;
        }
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
                self.seen_at_start();
            }
        }
        self.check(&wakes).await;
    }

    async fn remove(&mut self, agent: usize) {
        let answer = self.h.hub.remove_member(self.agents[agent].clone()).await;
        // The gate model: `MemberNotFound` for a removed member, and
        // `ModeratorRequired` for the moderator (`docs/design-m5.md`,
        // section 13.4).
        if let Err(expected) = self.model.gate.remove(agent) {
            self.refused(answer, &expected).await;
            return;
        }
        self.accepted(answer);
        let model = &mut self.model;
        model.last_turn_depth[agent] = None;
        model.waiters.retain(|waiter| *waiter != agent);
        model.armed[agent] = false;
        model.timer[agent] = None;
        // The roster changes (section 12.3).
        model.roster_rev += 1;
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
        let (expected, _) = model.gate.recover();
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
        // The updater: a new hub has no hold on new work.
        model.hold = false;
        model.parked.clear();
        if closed {
            model.deadlines.clear();
        } else {
            model.rearm();
            self.seen_at_start();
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

    /// The drain: the human lifts each limit and decides each undecided
    /// message, then the supervisor claims and finishes until no agent has a
    /// reason to claim. Each step goes through the checks.
    async fn drain(&mut self) {
        // The updater: the update service ends the hold on new work.
        if self.model.hold {
            self.step = "drain: the end of the hold on new work".to_owned();
            self.update_hold(false).await;
        }
        self.step = "drain: no limits".to_owned();
        if self.model.state == RoomState::Closed {
            self.room_action(RoomAction::Reopen).await;
        }
        let open = RoomSettings {
            turn_budget: None,
            turns_per_agent_per_hour: Some(600),
            concurrent_turns: Some(16),
            ..self.model.settings
        };
        self.update_settings(open).await;
        if self.model.state == RoomState::Paused {
            self.room_action(RoomAction::Resume).await;
        }
        // M5: the supervisor starts the session of a moderator that was
        // replaced, after its old turn ended.
        if let Some(moderator) = self.model.gate.active_moderator()
            && self.model.gate.replaced[moderator]
        {
            self.step = "drain: the new session of the moderator".to_owned();
            self.new_session().await;
        }
        // In half of the cases the moderator decides first, in two turns
        // (invariant 5, the half of the moderator; review of PR #423, P3-3).
        if self.moderator_first
            && let Some(moderator) = self.model.gate.active_moderator()
        {
            for round in 0..2 {
                self.step = format!("drain: the moderator decides, turn {round}");
                self.moderator_drain_turn(moderator).await;
            }
        }
        // The human decides each undecided message in `seq` order, so that
        // the order rule holds: `allow`, else a refusal.
        let undecided: Vec<Seq> = (1..=self.model.gate.len())
            .filter(|seq| self.model.gate.is_undecided(*seq))
            .collect();
        for seq in undecided {
            let choice = if self.model.gate.allow_targets(seq, None).is_empty() {
                Choice::Refuse { reason: false }
            } else {
                Choice::Allow
            };
            self.step = format!("drain: {choice:?} of {seq}");
            self.decide_seq(Caller::Human, seq, &choice).await;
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
    /// `failed`, a failed delivery of an active member has all its
    /// attempts, and no message waits for the moderator.
    async fn check_end(&mut self) {
        self.step = "the end".to_owned();
        let gate = GateRows::read(&mut self.raw, &self.room).await;
        check_gate_rows(&gate, true, &self.step);
        check_no_waiting(&gate, &self.step);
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
        !self.model.gate.removed[agent] && self.model.state != RoomState::Closed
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
                    runs && !self.model.gate.removed[row.agent],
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
                open <= usize::from(!self.model.gate.removed[agent]),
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
            shell_line: None,
            unsandboxed: false,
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
            0 => (ApprovalState::Allowed, None, None),
            1 => (ApprovalState::Allowed, Some(&NewRule::Exact), None),
            2 => (ApprovalState::Denied, None, Some("no")),
            _ => (ApprovalState::Denied, None, Some(STOP_REASON)),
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
            (state, remember.is_some()),
            "{}",
            self.step
        );
        let model = &mut self.m3.approvals[index];
        model.state = state;
        model.remember = remember.is_some();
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
                    None,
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
                self.model.replace_count[agent],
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
            replace_count: self.model.replace_count[agent],
        });
        self.sync_replaced();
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
        self.model.seen_roster[agent] = self.model.seen_roster[agent].min(card.roster);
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
    /// `roster_rev + 1` (M5) and `prompt_rev + 1`. A new description adds
    /// `roster_rev + 1` only (issue #428).
    ///
    /// Phone issue 1.3 (`docs/design-phone.md`, section 11.2): in one case
    /// of four the form loaded another preset than the stored one. The hub
    /// then refuses with `Changed` and writes nothing, after the check of a
    /// removed member and before the check of the room state.
    async fn edit(&mut self, agent: usize, change: u8) {
        let members = self.h.store().members(&self.room).await.unwrap();
        let old = members
            .iter()
            .find(|member| member.id == self.agents[agent])
            .unwrap()
            .agent_settings();
        let mut new = old.clone();
        let tag = self.m3.next("edit");
        match change % 6 {
            0 => new.role = format!("role {tag}"),
            1 => new.prompt = format!("prompt {tag}"),
            // Issue #428: with white space, which the hub trims.
            5 => new.about = format!("\tabout {tag} "),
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
        let stale = change / 6 % 4 == 3;
        let expected = if stale {
            match old.permission_preset {
                ai_chatrooms::model::PermissionPreset::FullAuto => {
                    ai_chatrooms::model::PermissionPreset::Ask
                }
                _ => ai_chatrooms::model::PermissionPreset::FullAuto,
            }
        } else {
            old.permission_preset
        };
        let answer = self
            .h
            .hub
            .edit_member(self.agents[agent].clone(), new.clone(), expected)
            .await;
        if self.model.gate.removed[agent] {
            self.refused(answer, "MemberNotFound").await;
            return;
        }
        if stale {
            self.refused(answer, "Changed").await;
            return;
        }
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        // M5 (`docs/design-m5.md`, section 12.2): the role of the moderator
        // does not change.
        if self.model.gate.moderator == Some(agent) && new.role != old.role {
            self.refused(answer, "InvalidArguments").await;
            return;
        }
        self.accepted(answer);
        let after = self.revs(agent).await;
        let role = new.role != old.role;
        let prompt = new.prompt != old.prompt;
        let about = new.about.trim() != old.about;
        if role || prompt || about {
            let model = &mut self.model;
            model.roster_rev += 1;
            model.roster_at[agent] = model.roster_rev;
            model.roles[agent].clone_from(&new.role);
            model.prompts[agent].clone_from(&new.prompt);
            model.abouts[agent] = new.about.trim().to_owned();
        }
        let stored = self.h.store().members(&self.room).await.unwrap();
        let row = stored
            .iter()
            .find(|member| member.id == self.agents[agent])
            .unwrap();
        assert_eq!(
            row.about, self.model.abouts[agent],
            "{}: the stored description after the Edit",
            self.step
        );
        assert_eq!(
            [
                after.current[0] - before.current[0],
                after.current[2] - before.current[2]
            ],
            // M5 (`docs/design-m5.md`, section 12.3): a new prompt also adds
            // 1 to `roster_rev`. Issue #428: a new description adds 1 to
            // `roster_rev` only.
            [
                u32::from(role || prompt || about),
                u32::from(role || prompt)
            ],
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
                about: String::new(),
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
        // The updater (`docs/design-updater.md`, section 7.1): the hold on
        // new work refuses Add agent first.
        if self.model.hold {
            self.refused(answer, "AppUpdating").await;
            return;
        }
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        if self.m3.knows(&vendor, &self.model.gate.removed) {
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
        model.gate.add_agent();
        model.open.push(VecDeque::new());
        model.last_turn_depth.push(None);
        model.agent_state.push("starting".to_owned());
        model.armed.push(true);
        model.timer.push(None);
        model.roster_rev += 1;
        model.roster_at.push(model.roster_rev);
        // The store sets `seen` of a late joiner to the revisions of the room
        // after the add: its first turn holds the whole roster.
        model.seen_roster.push(model.roster_rev);
        model.replace_count.push(0);
        model.joined.push(model.gate.len() + 1);
        model.roles.push("worker".to_owned());
        model.prompts.push(String::new());
        model.abouts.push(String::new());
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
        // The updater (`docs/design-updater.md`, section 7.1): during the
        // hold on new work the urgent claim takes nothing.
        let claimable: Vec<Seq> =
            if model.gate.removed[agent] || model.state != RoomState::Running || model.hold {
                Vec::new()
            } else {
                model
                    .gate
                    .deliveries
                    .iter()
                    .filter(|((seq, recipient), del)| {
                        *recipient == agent
                            && del.state == DeliveryState::Pending
                            && model.gate.msg(*seq).urgent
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
                    let message = self.model.gate.msg(item.seq);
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
                    let del = self.model.gate.deliveries.get_mut(&(*seq, agent)).unwrap();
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
            Op2::Hold { on } => {
                // No room is left: nobody works, and "off" wakes nobody.
                let answer = self.h.hub.set_update_hold(*on).await;
                assert!(
                    answer.as_ref().is_ok_and(Vec::is_empty),
                    "{}: the hold after the delete: {answer:?}",
                    self.step
                );
                self.model.hold = *on;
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

// ----- M5 (issue 5.2): the operations of `docs/design-m5.md`, section 19.1 -----
//
// The M5 test plays the moderator, the human and the supervisor of a replace
// against the real hub, on the one gate model (`GateModel`) and the M2
// model. Its rooms: a new room of M5, a room of an earlier version with no
// moderator (rule 7; `SetModerator` adds one), and a room of an earlier
// version with a moderator of M2 that the hub replaces at its first start
// (sections 13.6 and 13.8, also with a failed write of each step). Each
// operation goes through the checks of the M2 runner: each row against the
// model, `check_gate_rows` (the invariants 1 to 3, 6 and 7 of section 19.1
// on the rows), the wakes (invariant 8 and liveness), the batches against
// the claim of the model (invariant 11), `seen.roster` of the model (the
// roster delta), and the body of each decision notice against the texts of
// section 5.4. The model refuses what the hub must refuse: a claim, a
// decision and a send of a session that was replaced (invariant 9), a
// decision out of order (invariant 4), a refused resend in the hour. The
// rows of a replace (invariant 10) and the two-turn rule (invariant 12) are
// rows of the model. The drain lets the moderator decide first in half of
// the cases, then the human decides each waiting message (invariant 5).
impl Runner2 {
    /// `replaced` of the gate model, from the model of the two rows: the
    /// open session row has a lower `replace_count` than the member row. A
    /// member with no open session row is not refused (section 10.2).
    fn sync_replaced(&mut self) {
        for agent in 0..self.n() {
            let count = self.model.replace_count[agent];
            self.model.gate.replaced[agent] = self
                .m3
                .open_row(agent)
                .is_some_and(|row| row.replace_count < count);
        }
    }

    /// `seen_at_start` of the hub, at a start and at a Reopen (design-m2
    /// 7.1): an active agent with no open session row starts a new session
    /// with the roster of now.
    fn seen_at_start(&mut self) {
        for agent in self.model.active_agents() {
            if self.m3.open_row(agent).is_none() {
                self.model.seen_roster[agent] =
                    self.model.seen_roster[agent].max(self.model.roster_rev);
            }
        }
    }

    /// `seen.roster` and `replace_count` of each active agent in the store
    /// are the values of the model.
    async fn check_seen(&mut self) {
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT id, COALESCE(json_extract(seen_json, '$.roster'), 0), replace_count \
             FROM members WHERE room_id = ? AND kind = 'agent' AND removed_at IS NULL",
        )
        .bind(self.room.as_str())
        .fetch_all(&mut self.raw)
        .await
        .unwrap();
        for (id, roster, replaced) in rows {
            let Who::Agent(agent) = self.who(&id) else {
                unreachable!("an agent row");
            };
            assert_eq!(
                u32::try_from(replaced).unwrap(),
                self.model.replace_count[agent],
                "{}: replace_count of {}",
                self.step,
                self.names[agent]
            );
            assert_eq!(
                u32::try_from(roster).unwrap(),
                self.model.seen_roster[agent],
                "{}: seen.roster of {}",
                self.step,
                self.names[agent]
            );
        }
    }

    /// An agent that is not the moderator, by its index.
    fn not_moderator(&self, pick: usize) -> usize {
        let agent = pick % self.n();
        if self.model.gate.moderator == Some(agent) {
            (agent + 1) % self.n()
        } else {
            agent
        }
    }

    /// The earlier messages of a room of an earlier version, written by the
    /// routing of M2 before the hub knows the room, then the first start of
    /// the hub on M5: `recover`, then the upgrade of the room (section 13.8,
    /// then 13.6). With `split` a write of the upgrade fails: the hub logs
    /// it and runs on, then it crashes, and the next start upgrades the
    /// room.
    async fn earlier_start(&mut self, earlier: &[Earlier], split: Option<&Split>) {
        self.step = "start: the earlier messages".to_owned();
        let moderator = self.model.gate.moderator;
        let senders = self.model.human_at - usize::from(moderator.is_some());
        let store = open_store(&self.h.path, &self.clock).await;
        let mut writer = store.take_hub_writer().unwrap();
        for row in earlier {
            let body = self.body("e");
            let agent = |pick: u8| Who::Agent(usize::from(pick) % senders);
            let (from, to, state) = match *row {
                Earlier::HumanToNobody { state } => (Who::Human, Vec::new(), state),
                Earlier::AgentToNobody { agent: pick, state } => (agent(pick), Vec::new(), state),
                Earlier::HumanToAgent { agent: pick } => (Who::Human, vec![agent(pick)], 0),
            };
            let names: Vec<String> = to.iter().map(|who| self.name(*who)).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let seq = if from == Who::Human && to.is_empty() && moderator.is_none() {
                // A room that lost its moderator: the message waits with no
                // delivery (`earlier_post` writes no such row).
                writer
                    .append_message(
                        &NewMessage {
                            room_id: self.room.clone(),
                            from: self.human.clone(),
                            to: Vec::new(),
                            kind: MessageKind::Message,
                            body: body.clone(),
                            reply_to: None,
                            depth: 0,
                            urgent: false,
                            routing_state: RoutingState::NeedsHuman,
                            sent_in_turn: None,
                        },
                        &[],
                    )
                    .await
                    .unwrap()
                    .seq
            } else {
                common::earlier::earlier_post(
                    &mut writer,
                    &store,
                    &self.room,
                    &self.name(from),
                    &names,
                    &body,
                )
                .await
            };
            // The routing of M2: a message to nobody goes to the moderator,
            // or waits for the human with none.
            let (routing, recipients) = match (to.first(), moderator) {
                (Some(Who::Agent(agent)), _) => (RoutingState::Addressed, vec![*agent]),
                (Some(Who::Human), _) => (RoutingState::Addressed, Vec::new()),
                (None, Some(moderator)) => (RoutingState::NeedsRouting, vec![moderator]),
                (None, None) => (RoutingState::NeedsHuman, Vec::new()),
            };
            let expected = self.model.gate.commit(
                GateMsg {
                    from,
                    to,
                    kind: MessageKind::Message,
                    body,
                    reply_to: None,
                    depth: 0,
                    routing,
                    created_at: self.model.now,
                    decision: None,
                    urgent: false,
                },
                &recipients,
            );
            assert_eq!(
                seq, expected,
                "{}: the seq of an earlier message",
                self.step
            );
            // The state of the delivery to the moderator of M2.
            if let (Some(moderator), RoutingState::NeedsRouting) = (moderator, routing) {
                let (state, attempts, input) = match state % 4 {
                    1 => (DeliveryState::InTurn, 0, Some("earlier-in")),
                    2 => (DeliveryState::Done, 0, None),
                    3 => (DeliveryState::Failed, ATTEMPTS_TO_FAIL, None),
                    _ => (DeliveryState::Pending, 0, None),
                };
                sqlx::query(
                    "UPDATE deliveries SET state = ?, attempts = ?, input_id = ? \
                     WHERE room_id = ? AND seq = ?",
                )
                .bind(state.as_str())
                .bind(attempts)
                .bind(input)
                .bind(self.room.as_str())
                .bind(seq)
                .execute(&mut self.raw)
                .await
                .unwrap();
                let del = self
                    .model
                    .gate
                    .deliveries
                    .get_mut(&(seq, moderator))
                    .unwrap();
                del.state = state;
                del.attempts = attempts;
                del.input = input.map(str::to_owned);
            }
        }
        drop(writer);
        store.close().await;

        self.step = "start: the first start on M5".to_owned();
        if let Some(split) = split {
            self.set_split_flag(Some(split.flag())).await;
        }
        let report = self.h.crash(None).await;
        let (expected, _) = self.model.gate.recover();
        assert_eq!(report, expected, "{}: the report of recover", self.step);
        if split.is_some() {
            self.step = "start: the start after the failed upgrade".to_owned();
            self.h.hub.ready().await.unwrap();
            self.h.abort().await;
            self.set_split_flag(None).await;
            let report = self.h.restart(None).await;
            let (expected, _) = self.model.gate.recover();
            assert_eq!(report, expected, "{}: the report of recover", self.step);
        }
        // The upgrade of the hub start: section 13.8, then the replace of
        // the moderator of M2 with the settings of its row (section 13.6).
        self.model.gate.convert_human();
        if moderator.is_some() {
            self.set_moderator_model(String::new(), String::new());
        }
        // `recover` sets each agent of a running room to `starting`.
        for agent in self.model.active_agents() {
            self.model.armed[agent] = true;
            self.model.agent_state[agent] = "starting".to_owned();
        }
        self.model.rearm();
        self.sync_replaced();
    }

    /// The model of a committed `SetModerator` (sections 10.2 and 13.4):
    /// the gate part, `roster_rev + 1`, the member row (`roster_at`,
    /// `seen` of the room after the change, `replace_count + 1` at a
    /// replace), the room event and a new deadline of each waiting message.
    /// The supervisor starts an actor (an add) or a new one (a replace),
    /// which claims. Returns the moderator and `true` for a replace. The
    /// caller adds the member ID of an add.
    fn set_moderator_model(&mut self, prompt: String, about: String) -> (usize, bool) {
        let replace = self.model.gate.active_moderator().is_some();
        let model = &mut self.model;
        model.roster_rev += 1;
        let (moderator, waiting) = model.gate.set_moderator();
        if replace {
            model.replace_count[moderator] += 1;
            model.prompts[moderator] = prompt;
            model.abouts[moderator] = about;
        } else {
            model.open.push(VecDeque::new());
            model.last_turn_depth.push(None);
            model.agent_state.push("starting".to_owned());
            model.armed.push(true);
            model.timer.push(None);
            model.roster_at.push(0);
            model.roles.push("moderator".to_owned());
            model.prompts.push(prompt);
            model.abouts.push(about);
            model.seen_roster.push(0);
            model.replace_count.push(0);
            model.joined.push(0);
            self.names.push(MODERATOR_NAME.to_owned());
            self.sessions.push(None);
            self.m3.sessions.push(Vec::new());
            self.m3.adopt.push(None);
        }
        let model = &mut self.model;
        model.joined[moderator] = model.gate.len() + 1;
        model.roster_at[moderator] = model.roster_rev;
        model.seen_roster[moderator] = model.roster_rev;
        model.armed[moderator] = true;
        model.event(Ev::ModeratorSet);
        let at = model.now + model.timeout();
        for seq in waiting {
            model.deadlines.insert(seq, at);
            model.parked.remove(&seq);
        }
        (moderator, replace)
    }

    /// The spec of a `SetModerator` with a new prompt: the name of the
    /// moderator (a replace keeps it), else `MODERATOR_NAME`.
    fn moderator_spec(&mut self) -> NewModerator {
        self.moderator_prompts += 1;
        NewModerator {
            name: match self.model.gate.active_moderator() {
                Some(moderator) => self.names[moderator].clone(),
                None => MODERATOR_NAME.to_owned(),
            },
            settings: ModeratorSettings {
                // Issue #428: with white space, which the hub trims.
                about: format!(" moderator about {}\n", self.moderator_prompts),
                provider: ProviderId::from("test-provider"),
                model: None,
                effort: None,
                prompt: format!("moderator prompt {}", self.moderator_prompts),
                context_policy: None,
                compact_threshold: None,
            },
        }
    }

    /// `SetModerator` (section 13.4): an add, or a replace.
    async fn set_moderator(&mut self) {
        let spec = self.moderator_spec();
        let prompt = spec.settings.prompt.clone();
        // The hub stores the trimmed description (issue #428).
        let about = spec.settings.about.trim().to_owned();
        let answer = self.h.hub.set_moderator(self.room.clone(), spec).await;
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
            return;
        }
        let view = self.accepted(answer);
        let (moderator, replace) = self.set_moderator_model(prompt, about);
        if replace {
            assert_eq!(
                view.id, self.agents[moderator],
                "{}: a replace keeps the member",
                self.step
            );
        } else {
            lock(&self.h.rec.rooms).insert(view.id.clone(), self.room.clone());
            self.agents.push(view.id);
        }
        self.sync_replaced();
        self.check(&[]).await;
    }

    /// The start of a new actor of the moderator (section 10.2, step 4). The
    /// old actor stopped first: its turn ends `Done`, with its inputs. The
    /// start fact ends the open row with a lower `replace_count`, and a new
    /// row opens with the count of the member. Then the actor claims.
    async fn new_session(&mut self) {
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        if !self.actor_runs(moderator) {
            self.check(&[]).await;
            return;
        }
        if !self.model.open[moderator].is_empty() {
            let inputs: Vec<String> = self.model.open[moderator]
                .iter()
                .map(|open| open.id.clone())
                .collect();
            self.step.push_str(": the old turn ends");
            self.finish(moderator, inputs, Outcome::Done).await;
        }
        self.model.armed[moderator] = true;
        let count = self.model.replace_count[moderator];
        if let Some(row) = self.m3.open_row(moderator).cloned()
            && row.replace_count < count
        {
            self.step.push_str(": the old row ends");
            self.h
                .store()
                .supervisor()
                .end_session(&SessionRowId::from(row.id.as_str()))
                .await
                .unwrap();
            self.m3.open_row_mut(moderator).unwrap().ended = true;
            self.sync_replaced();
            self.check(&[]).await;
        }
        if self.m3.open_row(moderator).is_none() {
            self.step.push_str(": the new row");
            let vendor = self.m3.next("vendor");
            self.open_row(moderator, vendor, SessionOrigin::Started)
                .await;
        }
        self.check(&[]).await;
    }

    /// The stored state of the moderator: `error`, `held` or `idle`.
    async fn moderator_down(&mut self, state: u8) {
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let state =
            [MemberState::Error, MemberState::Held, MemberState::Idle][usize::from(state) % 3];
        let answer = self
            .h
            .hub
            .set_member_status(self.agents[moderator].clone(), MemberStatus::new(state))
            .await;
        self.accepted(answer);
        self.model.agent_state[moderator] = state.as_str().to_owned();
        self.check(&[]).await;
    }

    /// One turn of the moderator (`Op2::ModeratorTurn`).
    async fn moderator_turn(&mut self, steps: &[Step5], advance: Option<u8>, outcome: Outcome) {
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let base = self.step.clone();
        let before = self.model.open[moderator].len();
        self.step = format!("{base}: the claim of the moderator");
        self.claim(moderator, true).await;
        if self.model.open[moderator].len() == before {
            self.step = base;
            return;
        }
        let input = self.model.open[moderator].back().unwrap().id.clone();
        // The gate items of the batch, in `seq` order.
        let items: Vec<Seq> = self
            .model
            .gate
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == moderator
                    && del.needs_routing
                    && del.input.as_deref() == Some(input.as_str())
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        if let Some(step) = advance {
            self.step = format!("{base}: the time limit passes in the turn");
            self.advance(STEPS[usize::from(step) % STEPS.len()]).await;
        }
        for (index, step) in steps.iter().enumerate() {
            let Some(choice) = &step.choice else {
                continue;
            };
            let seq = if items.is_empty() {
                let undecided = |message: &GateMsg| {
                    message.decision.is_none()
                        && matches!(
                            message.routing,
                            RoutingState::NeedsRouting | RoutingState::NeedsHuman
                        )
                };
                match self.pick_seq(step.pick, undecided, true) {
                    Some(seq) => seq,
                    None => continue,
                }
            } else {
                items[usize::from(step.pick) % items.len()]
            };
            let by = if step.human {
                Caller::Human
            } else {
                Caller::Agent(moderator)
            };
            self.step = format!("{base}: step {index}, {by:?} decides {seq} ({choice:?})");
            self.decide_seq(by, seq, choice).await;
        }
        self.step = format!("{base}: the finish {outcome:?}");
        if self.model.open[moderator]
            .iter()
            .any(|open| open.id == input)
        {
            self.finish(moderator, vec![input], outcome).await;
        }
        self.step = base;
    }

    /// `Op2::Burst`.
    async fn burst(&mut self, count: u8, plain: bool, steps: &[Step5]) {
        let base = self.step.clone();
        // The waiting limit holds no sender of the burst.
        if self.model.state != RoomState::Closed
            && self
                .model
                .settings
                .waiting_per_agent
                .is_some_and(|limit| limit < u32::from(count))
        {
            self.step = format!("{base}: no waiting limit");
            let settings = RoomSettings {
                waiting_per_agent: Some(50),
                ..self.model.settings
            };
            self.update_settings(settings).await;
        }
        let senders: Vec<usize> = self
            .model
            .active_agents()
            .into_iter()
            .filter(|agent| self.model.gate.moderator != Some(*agent))
            .collect();
        if senders.len() >= 2 {
            for index in 0..usize::from(count) {
                let from = senders[index % senders.len()];
                let to = senders[(index + 1) % senders.len()];
                self.step = format!("{base}: gated send {index}");
                self.send(Who::Agent(from), &[To::Agent(to)], false, None, false)
                    .await;
            }
        }
        if plain && let Some(moderator) = self.model.gate.active_moderator() {
            self.step = format!("{base}: a message of the human to the moderator");
            self.send(Who::Human, &[To::Agent(moderator)], false, None, false)
                .await;
        }
        self.step = base;
        self.moderator_turn(steps, None, Outcome::Done).await;
    }

    /// `Op2::OrderedContinue`.
    async fn ordered_continue(&mut self, a: usize, b: usize) {
        let a = self.not_moderator(a);
        let mut b = self.not_moderator(b);
        if b == a {
            b = self.not_moderator(a + 1);
        }
        if a == b
            || self.model.gate.active_moderator().is_none()
            || self.model.state == RoomState::Closed
        {
            self.check(&[]).await;
            return;
        }
        let base = self.step.clone();
        self.step = format!("{base}: depth cap 1");
        let settings = RoomSettings {
            depth_cap: Some(1),
            waiting_per_agent: Some(50),
            ..self.model.settings
        };
        self.update_settings(settings).await;
        let first = self.model.gate.next_seq();
        self.step = format!("{base}: b sends to a");
        self.send(Who::Agent(b), &[To::Agent(a)], false, None, false)
            .await;
        let second = self.model.gate.next_seq();
        self.step = format!("{base}: a sends to b");
        self.send(Who::Agent(a), &[To::Agent(b)], false, None, false)
            .await;
        if second <= self.model.gate.len() {
            self.step = format!("{base}: the human allows {second}");
            self.decide_seq(Caller::Human, second, &Choice::Allow).await;
        }
        let before = self.model.open[b].len();
        self.step = format!("{base}: the turn of b");
        self.claim(b, true).await;
        let capped = self.model.gate.next_seq();
        if self.model.open[b].len() > before {
            let input = self.model.open[b].back().unwrap().id.clone();
            self.send(Who::Agent(b), &[To::Agent(a)], false, None, false)
                .await;
            self.finish(b, vec![input], Outcome::Done).await;
        }
        if capped <= self.model.gate.len() {
            self.step = format!("{base}: Continue of {capped}");
            self.continue_seq(capped).await;
            if first < capped {
                self.step = format!("{base}: the human allows {first}");
                self.decide_seq(Caller::Human, first, &Choice::Allow).await;
            }
            self.step = format!("{base}: Continue of {capped} again");
            self.continue_seq(capped).await;
        }
        self.step = base;
    }

    /// `Split::Decide`: a gate decision whose change of state fails. The
    /// model refuses it, or the hub answers the store error and changes
    /// nothing.
    async fn split_decide(&mut self, by: Caller, pick: u8, choice: &Choice) {
        // A moderator that can decide, and a message that it can decide
        // (review of PR #423).
        let base = self.step.clone();
        self.fresh_moderator().await;
        self.step = format!("{base}: a gated send");
        self.gated_item().await;
        self.step = base;
        let by = self.caller(by);
        // An undecided message with no earlier waiting message of its
        // sender, so that the order rule holds.
        let gate = &self.model.gate;
        let undecided = |message: &GateMsg| {
            message.decision.is_none()
                && matches!(
                    message.routing,
                    RoutingState::NeedsRouting | RoutingState::NeedsHuman
                )
                && gate
                    .waiting_of(message.from)
                    .first()
                    .is_some_and(|first| gate.msg(*first).body == message.body)
        };
        let Some(seq) = self.pick_seq(pick, undecided, true) else {
            self.check(&[]).await;
            return;
        };
        let reason = match choice {
            Choice::Allow => None,
            Choice::Redirect { reason, .. } | Choice::Refuse { reason } => {
                reason.then(|| self.body("reason "))
            }
        };
        let names: Vec<String> = match choice {
            Choice::Redirect { to, .. } => to.iter().map(|to| self.to_name(*to)).collect(),
            _ => Vec::new(),
        };
        let caller = match by {
            Caller::Human | Caller::Moderator => Who::Human,
            Caller::Agent(agent) => Who::Agent(agent),
        };
        self.set_split_flag(Some("decide")).await;
        let answer = self
            .h
            .hub
            .decide(
                self.origin(caller),
                self.room.clone(),
                seq,
                decision_draft(choice, names, reason.clone()),
            )
            .await;
        let closed = self.model.state == RoomState::Closed;
        let mut probe = self.model.gate.clone();
        match probe.decide(
            caller,
            seq,
            choice,
            reason.as_deref(),
            closed,
            self.model.now,
        ) {
            Err(expected) => self.refused(answer, &expected).await,
            Ok(_) => {
                assert!(
                    matches!(answer, Err(HubError::Store(_))),
                    "{}: a decision whose write fails answers a store error: {answer:?}",
                    self.step
                );
                self.check(&[]).await;
            }
        }
    }

    /// `Split::SetModerator`: a set whose room event fails.
    async fn split_set_moderator(&mut self) {
        let spec = self.moderator_spec();
        self.set_split_flag(Some("set_moderator")).await;
        let answer = self.h.hub.set_moderator(self.room.clone(), spec).await;
        if self.model.state == RoomState::Closed {
            self.refused(answer, "InvalidRoomState(closed)").await;
        } else {
            assert!(
                matches!(answer, Err(HubError::Store(_))),
                "{}: a set whose write fails answers a store error: {answer:?}",
                self.step
            );
            self.check(&[]).await;
        }
    }

    /// `Split::Finish`: a turn of the moderator with no decision, then a
    /// second turn whose finish fails at the change of a message to
    /// `needs_human`. A finish that sends no message to `needs_human`
    /// commits.
    async fn split_finish(&mut self, outcome: Outcome) {
        self.fresh_moderator().await;
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let base = self.step.clone();
        // A gate item, so that the second finish reaches the split point.
        self.step = format!("{base}: a gated send");
        self.gated_item().await;
        self.step = format!("{base}: a turn with no decision");
        self.moderator_turn(&[], None, Outcome::Done).await;
        let before = self.model.open[moderator].len();
        self.step = format!("{base}: the claim of the second turn");
        self.claim(moderator, true).await;
        self.set_split_flag(Some("needs_human")).await;
        if self.model.open[moderator].len() > before {
            let open = self.model.open[moderator].back().unwrap().clone();
            let inputs = vec![open.id.clone()];
            let mut probe = self.model.gate.clone();
            let finished = probe.finish(moderator, &inputs, outcome, open.turn.as_deref());
            self.step = format!("{base}: the finish {outcome:?}");
            if finished.escalated.is_empty() {
                self.finish(moderator, inputs, outcome).await;
            } else {
                let answer = self
                    .h
                    .hub
                    .finish_inputs(
                        self.agents[moderator].clone(),
                        vec![InputId::from(open.id.as_str())],
                        open.turn.as_deref().map(TurnId::from),
                        outcome.input_outcome(),
                    )
                    .await;
                assert!(
                    matches!(answer, Err(HubError::Store(_))),
                    "{}: a finish whose write fails answers a store error: {answer:?}",
                    self.step
                );
                self.check(&[]).await;
            }
        }
        self.step = base;
    }

    /// `Split::Escalate`: the clock passes the time limit, and the change
    /// to `needs_human` fails. The test checks nothing before the crash: the
    /// timer of the hub ran in the barrier, and the next start sends each
    /// due message to `needs_human`.
    async fn split_escalate(&mut self) {
        // A gate item, so that a deadline is due.
        let base = self.step.clone();
        self.step = format!("{base}: a gated send");
        self.gated_item().await;
        self.step = base;
        self.set_split_flag(Some("needs_human")).await;
        let by = STEPS[STEPS.len() - 1];
        self.clock.advance(by);
        self.model.now += by;
        self.h
            .hub
            .mark_read(self.room.clone(), 0)
            .await
            .unwrap_or_else(|error| panic!("{}: the barrier failed: {error:?}", self.step));
    }

    /// A gated send of an agent that is not the moderator: to another such
    /// agent, or to nobody when it is the only one. The sender is the one
    /// with the fewest waiting messages. Returns the `seq` of the message
    /// when the hub stored it undecided.
    async fn gated_item(&mut self) -> Option<Seq> {
        let senders: Vec<usize> = self
            .model
            .active_agents()
            .into_iter()
            .filter(|agent| self.model.gate.moderator != Some(*agent))
            .collect();
        let from = *senders
            .iter()
            .min_by_key(|agent| self.model.gate.waiting_of(Who::Agent(**agent)).len())?;
        let to: Vec<To> = senders
            .iter()
            .find(|agent| **agent != from)
            .map(|agent| To::Agent(*agent))
            .into_iter()
            .collect();
        let seq = self.model.gate.next_seq();
        self.send(Who::Agent(from), &to, false, None, false).await;
        (seq <= self.model.gate.len() && self.model.gate.is_undecided(seq)).then_some(seq)
    }

    /// The new session of a moderator that was replaced (`NewSession`), so
    /// that the next steps reach the gate items. The operations of the old
    /// session (`OldSession*`) do not call it. `ReplaceInTurn` calls it
    /// before its claim.
    async fn fresh_moderator(&mut self) {
        if self
            .model
            .gate
            .active_moderator()
            .is_some_and(|moderator| self.model.gate.replaced[moderator])
        {
            let base = self.step.clone();
            self.step = format!("{base}: the new session of the moderator");
            self.new_session().await;
            self.step = base;
        }
    }

    /// `Op2::ModeratorClaim`.
    async fn moderator_claim(&mut self, send: bool, then: Option<(u8, u8)>) {
        self.fresh_moderator().await;
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let base = self.step.clone();
        if send {
            self.step = format!("{base}: a gated send");
            self.gated_item().await;
        }
        self.step = format!("{base}: the claim of the moderator");
        self.claim(moderator, true).await;
        if let Some((then, pick)) = then {
            self.step = format!("{base}: then {then}");
            match then {
                0 => {
                    self.room_action(RoomAction::Pause).await;
                    self.room_action(RoomAction::Resume).await;
                }
                1 => {
                    self.room_action(RoomAction::Close).await;
                    self.room_action(RoomAction::Reopen).await;
                }
                2 | 5 => self.remove(usize::from(pick) % self.n()).await,
                3 => self.crash().await,
                _ => self.room_action(RoomAction::Pause).await,
            }
        }
        self.step = base;
    }

    /// `Op2::ReplaceInTurn`: a gate item, the claim of the moderator, a
    /// replace, then the finish of the old turn with `outcome`, or a crash.
    async fn replace_in_turn(&mut self, outcome: Option<Outcome>) {
        self.fresh_moderator().await;
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let base = self.step.clone();
        self.step = format!("{base}: a gated send");
        self.gated_item().await;
        self.step = format!("{base}: the claim of the moderator");
        self.claim(moderator, true).await;
        self.step = format!("{base}: the replace");
        self.set_moderator().await;
        match outcome {
            Some(outcome) if !self.model.open[moderator].is_empty() => {
                let inputs: Vec<String> = self.model.open[moderator]
                    .iter()
                    .map(|open| open.id.clone())
                    .collect();
                self.step = format!("{base}: the old session finishes {outcome:?}");
                self.finish(moderator, inputs, outcome).await;
            }
            Some(_) => {}
            None => {
                self.step = format!("{base}: a crash");
                self.crash().await;
            }
        }
        self.step = base;
    }

    /// `Op2::RefusedResend`: the human refuses a gated message, then its
    /// sender sends the same body to the same members again: after the
    /// duplicate window (the hub answers `RefusedBefore`), then after more
    /// than one hour (the hub accepts it). The model decides each answer.
    async fn refused_resend(&mut self, reason: bool) {
        let base = self.step.clone();
        self.step = format!("{base}: a gated send");
        let Some(seq) = self.gated_item().await else {
            self.step = base;
            return;
        };
        // The order rule: the earlier messages of the sender first.
        let from = self.model.gate.msg(seq).from;
        for earlier in self.model.gate.waiting_of(from) {
            if earlier < seq {
                self.step = format!("{base}: the human allows {earlier}");
                self.decide_seq(Caller::Human, earlier, &Choice::Allow)
                    .await;
            }
        }
        self.step = format!("{base}: the human refuses {seq}");
        self.decide_seq(Caller::Human, seq, &Choice::Refuse { reason })
            .await;
        // After the duplicate window of 60 s.
        self.step = format!("{base}: the clock");
        self.advance(STEPS[1]).await;
        self.step = format!("{base}: the resend in the hour");
        self.send(from, &[], false, None, true).await;
        self.step = format!("{base}: the clock passes the hour");
        self.advance(STEPS[3]).await;
        self.step = format!("{base}: the resend after the hour");
        self.send(from, &[], false, None, true).await;
        self.step = base;
    }

    /// `Op2::CountedTurns`: a gate item, then three turns of the moderator
    /// that end with a counted retry, or two such turns, a claim and a
    /// crash. The gate delivery fails at its last attempt, and its message
    /// goes to `needs_human` (section 4.3).
    async fn counted_turns(&mut self, crash: bool) {
        self.fresh_moderator().await;
        let Some(moderator) = self.model.gate.active_moderator() else {
            self.check(&[]).await;
            return;
        };
        let base = self.step.clone();
        self.step = format!("{base}: a gated send");
        self.gated_item().await;
        let turns = if crash { 2 } else { 3 };
        for turn in 0..turns {
            self.step = format!("{base}: counted turn {turn}");
            self.moderator_turn(&[], None, Outcome::CountedRetry).await;
        }
        if crash {
            self.step = format!("{base}: the last claim");
            self.claim(moderator, true).await;
            self.step = format!("{base}: a crash");
            self.crash().await;
        }
        self.step = base;
    }

    /// The text of the decision notice of message `seq` (section 5.4), from
    /// the decision of the model and the templates of `templates/notice.txt`.
    fn notice_text(&self, seq: Seq) -> String {
        let message = self.model.gate.msg(seq);
        let decision = message.decision.as_ref().unwrap();
        let name = |who: &Who| -> String {
            let name = match who {
                Who::Human => HUMAN_MEMBER_NAME.to_owned(),
                Who::Agent(agent) => self.names[*agent].clone(),
            };
            format!("\"{name}\"")
        };
        let list =
            |members: &[Who]| -> String { members.iter().map(name).collect::<Vec<_>>().join(", ") };
        let named: Vec<Who> = message
            .to
            .iter()
            .copied()
            .filter(|who| *who != message.from)
            .collect();
        let to = list(&named);
        let new = list(&decision.to);
        let redirect = decision.action == DecisionAction::Redirect;
        match (&decision.note, redirect, named.is_empty()) {
            (Some(reason), false, false) => {
                format!("Your message #{seq} to {to} was not delivered. Reason: {reason}")
            }
            (Some(reason), false, true) => {
                format!("Your message #{seq} went to no member. Reason: {reason}")
            }
            (Some(reason), true, false) => format!(
                "Your message #{seq} to {to} went to {new} and not to {to}. Reason: {reason}"
            ),
            (Some(reason), true, true) => {
                format!("Your message #{seq} went to {new}. Reason: {reason}")
            }
            (None, false, false) => format!("The human dismissed your message #{seq} to {to}."),
            (None, false, true) => format!("The human dismissed your message #{seq}."),
            (None, true, false) => {
                format!("The human sent your message #{seq} to {new} instead of {to}.")
            }
            (None, true, true) => format!("The human sent your message #{seq} to {new}."),
        }
    }

    /// One turn of the moderator in the drain: the open turn ends, then a
    /// claim, and the moderator decides each gate item of its batch in
    /// `seq` order (`allow`, else a refusal with a reason; every third item
    /// a refusal), then the turn ends `Done`.
    async fn moderator_drain_turn(&mut self, moderator: usize) {
        let base = self.step.clone();
        let open: Vec<String> = self.model.open[moderator]
            .iter()
            .map(|open| open.id.clone())
            .collect();
        if !open.is_empty() {
            self.step = format!("{base}: the open turn ends");
            self.finish(moderator, open, Outcome::Done).await;
        }
        let before = self.model.open[moderator].len();
        self.step = format!("{base}: the claim");
        self.claim(moderator, true).await;
        if self.model.open[moderator].len() == before {
            self.step = base;
            return;
        }
        let input = self.model.open[moderator].back().unwrap().id.clone();
        let items: Vec<Seq> = self
            .model
            .gate
            .deliveries
            .iter()
            .filter(|((_, recipient), del)| {
                *recipient == moderator
                    && del.needs_routing
                    && del.input.as_deref() == Some(input.as_str())
            })
            .map(|((seq, _), _)| *seq)
            .collect();
        for (index, seq) in items.into_iter().enumerate() {
            let choice = if index % 3 == 2 || self.model.gate.allow_targets(seq, None).is_empty() {
                Choice::Refuse { reason: true }
            } else {
                Choice::Allow
            };
            self.step = format!("{base}: the moderator decides {seq} ({choice:?})");
            self.decide_seq(Caller::Agent(moderator), seq, &choice)
                .await;
        }
        self.step = format!("{base}: the finish");
        if self.model.open[moderator]
            .iter()
            .any(|open| open.id == input)
        {
            self.finish(moderator, vec![input], Outcome::Done).await;
        }
        self.step = base;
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

/// The count of cases of the M5 test when `HUB_PROPERTY_CASES` is not set.
const M5_DEFAULT_CASES: u32 = 128;

fn m5_config() -> ProptestConfig {
    let base = config(M5_DEFAULT_CASES * M2_DIVISOR);
    ProptestConfig {
        cases: (base.cases / M2_DIVISOR).max(1),
        ..base
    }
}

proptest! {
    #![proptest_config(m5_config())]

    /// `docs/design-m5.md`, section 19.1 (issue 5.2): the M2 operations
    /// interleaved with gated sends, the turns of the moderator with each
    /// decision (also of the human in the same turn, a wrong order, the time
    /// limit in the turn), bursts over the claim cap, two turns with no
    /// decision, Continue under the order rule, the set and the replace of
    /// the moderator with the calls of the session that was replaced (also
    /// a replace in a turn with each end of the old turn), a moderator that
    /// cannot run, a claim of the moderator that the room actions, a remove
    /// and a crash meet, the refused resend, a gate delivery that fails at
    /// its last attempt, and a crash inside each transaction of the gate, in
    /// new rooms and in rooms of an earlier version. Each row follows the
    /// one gate model, and the twelve invariants hold.
    #[test]
    fn m5_operations_keep_the_gate_the_decisions_and_the_deliveries_correct(
        case in case5()
    ) {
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
        settings: no_limits(),
        ops,
        start: Start5::Moderated,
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
        waiting: 3,
        moderator: 0,
    }
}

/// The moderator of the fixed cases: the room has 2 other agents.
const FIXED_MODERATOR: usize = 2;

/// A message of agent 0 to agent 1: it waits at the gate (rule 6).
fn agent_to_agent() -> Op2 {
    Op2::Send {
        from: Some(0),
        to: vec![To::Agent(1)],
        fyi: false,
        reply_to: None,
        repeat: false,
    }
}

/// A decision of the human about message 1.
fn human_decides_message_1(choice: Choice) -> Op2 {
    Op2::Decide {
        by: Caller::Human,
        pick: 0,
        undecided: true,
        choice,
    }
}

/// A turn of the moderator that decides nothing.
fn moderator_turn(outcome: Outcome) -> Op2 {
    Op2::Turn {
        agent: FIXED_MODERATOR,
        to: Vec::new(),
        outcome,
        decide: Some((0, None)),
    }
}

/// A gate delivery that is `in_turn` when its message is decided never goes
/// back to `pending` and never fails: a retry (also of a re-flagged row) and
/// a crash close it (`docs/design-m5.md`, section 4.3; review of PR #261). A
/// redirect to the moderator makes its gate delivery a new `pending` row. A
/// gate delivery with no decision is re-flagged at the first `Done`, and its
/// message goes to `needs_human` at the second `Done` and at the last
/// attempt. The random cases seldom make these sequences.
#[test]
fn a_decision_during_the_turn_of_the_moderator_closes_its_row() {
    let retry = Op2::Finish {
        agent: FIXED_MODERATOR,
        outcome: Outcome::CountedRetry,
        picks: vec![0],
    };
    let claim = Op2::Claim {
        agent: FIXED_MODERATOR,
        start: true,
    };
    let refuse = Choice::Refuse { reason: false };
    let cases = [
        // The sequence of the review: a re-flagged row is `in_turn` at the
        // decision, then the turn ends with a retry.
        vec![
            agent_to_agent(),
            moderator_turn(Outcome::Done),
            claim.clone(),
            human_decides_message_1(Choice::Allow),
            retry.clone(),
        ],
        // A refusal, a retry, then the remove of the moderator, which the hub
        // refuses.
        vec![
            agent_to_agent(),
            claim.clone(),
            human_decides_message_1(refuse.clone()),
            retry.clone(),
            Op2::Remove {
                agent: FIXED_MODERATOR,
            },
        ],
        // A redirect of the human to the moderator while its gate delivery
        // is `in_turn`, then the retry.
        vec![
            agent_to_agent(),
            claim.clone(),
            human_decides_message_1(Choice::Redirect {
                to: vec![To::Agent(FIXED_MODERATOR)],
                reason: true,
            }),
            retry.clone(),
        ],
        // A crash after the decision.
        vec![
            agent_to_agent(),
            claim.clone(),
            human_decides_message_1(Choice::Allow),
            Op2::Crash,
        ],
        // The moderator decides in its own turn, and the turn fails.
        vec![
            agent_to_agent(),
            Op2::Turn {
                agent: FIXED_MODERATOR,
                to: Vec::new(),
                outcome: Outcome::UncountedRetry,
                decide: Some((
                    0,
                    Some(Choice::Redirect {
                        to: vec![To::Agent(1)],
                        reason: true,
                    }),
                )),
            },
        ],
        // Two turns with no decision: the re-flag, then `needs_human`.
        vec![
            agent_to_agent(),
            moderator_turn(Outcome::Done),
            moderator_turn(Outcome::Done),
        ],
        // The last attempt: `failed`, and `needs_human`.
        vec![
            agent_to_agent(),
            moderator_turn(Outcome::CountedRetry),
            moderator_turn(Outcome::CountedRetry),
            moderator_turn(Outcome::CountedRetry),
        ],
        // A crash at the last attempt: `recover` fails the gate delivery and
        // sends the message to `needs_human`.
        vec![
            agent_to_agent(),
            moderator_turn(Outcome::CountedRetry),
            moderator_turn(Outcome::CountedRetry),
            claim,
            Op2::Crash,
        ],
    ];
    for ops in cases {
        let case = Case2 {
            agents: 2,
            settings: no_limits(),
            ops,
            start: Start5::Moderated,
        };
        run_with_limit(&case.clone(), run_case2(case));
    }
}

/// A crash between the two writes of a command (issue #262; review of PR
/// #261, P3-4). The random cases make it, but seldom with the rows that the
/// second write changes.
#[test]
fn a_crash_between_the_two_writes_of_a_command_loses_nothing() {
    // The proposal message commits; the proposal does not. The moderator
    // proposes again.
    let ops = vec![
        Op2::Split(Split::ProposeClose),
        Op2::ProposeClose {
            by: Caller::Moderator,
        },
    ];
    let case = Case2 {
        agents: 2,
        settings: no_limits(),
        ops,
        start: Start5::Moderated,
    };
    run_with_limit(&case.clone(), run_case2(case));
}

/// The updater (`docs/design-updater.md`, sections 7.1 and 12.1): the hold
/// on new work over a turn that runs, a gate item whose time limit passes, an
/// urgent post, the refused paths, a crash during the hold, and a set and a
/// clear done twice. The random cases seldom make these sequences.
#[test]
fn the_hold_on_new_work_loses_nothing_and_always_ends() {
    let human_to = |agent: usize, urgent: bool| {
        let to = vec![To::Agent(agent)];
        if urgent {
            Op2::Urgent {
                from: None,
                to,
                fyi: false,
                reply_to: None,
            }
        } else {
            Op2::Send {
                from: None,
                to,
                fyi: false,
                reply_to: None,
                repeat: false,
            }
        }
    };
    let long = Op2::Advance(3);
    let ops = vec![
        // A turn of agent 0 starts before the hold: the answer names it.
        human_to(0, false),
        Op2::Claim {
            agent: 0,
            start: true,
        },
        Op2::Hold { on: true },
        Op2::Hold { on: true },
        // A gate item and a post during the hold wait; the moderator and
        // agent 1 are held.
        agent_to_agent(),
        human_to(1, false),
        Op2::Claim {
            agent: 1,
            start: true,
        },
        moderator_turn(Outcome::Done),
        // An urgent post: the urgent claim into the running turn takes
        // nothing.
        human_to(0, true),
        Op2::UrgentClaim { agent: 0 },
        // The time limit of the gate item passes: it does not escalate.
        long.clone(),
        // The refused paths, and the permitted Pause.
        Op2::Room(RoomAction::Resume),
        Op2::Room(RoomAction::Pause),
        Op2::Room(RoomAction::Resume),
        Op2::Adopt {
            pick: 0,
            known: false,
        },
        // The turn of agent 0 ends normally.
        Op2::Finish {
            agent: 0,
            outcome: Outcome::Done,
            picks: vec![0],
        },
        // "Off": a new time limit from now, and a wake for each agent.
        Op2::Hold { on: false },
        Op2::Hold { on: false },
        Op2::Room(RoomAction::Resume),
        // The new limit passes: the item goes to the human then (review of
        // PR #545, P3-3).
        long.clone(),
        // A crash during the hold ends it.
        Op2::Hold { on: true },
        long.clone(),
        Op2::Crash,
        Op2::Claim {
            agent: 1,
            start: true,
        },
        // A hold over a close and a reopen: a gate item is set aside, the
        // Close drops it, "off" gives the closed room no deadline, and the
        // Reopen arms the item again (review of PR #545, P3-3).
        agent_to_agent(),
        Op2::Hold { on: true },
        long.clone(),
        Op2::Room(RoomAction::Close),
        Op2::Room(RoomAction::Reopen),
        Op2::Hold { on: false },
        long.clone(),
        Op2::Room(RoomAction::Reopen),
        long,
        Op2::Hold { on: true },
    ];
    let case = Case2 {
        agents: 2,
        settings: no_limits(),
        ops,
        start: Start5::Moderated,
    };
    run_with_limit(&case.clone(), run_case4(case));
}

/// The duplicate check and the turn rate apply after large steps of the
/// clock: the store stamps `created_at` and `started_at` with the clock of
/// the hub (issue #262; review of PR #261, P3-5).
#[test]
fn the_guardrails_apply_after_a_large_step_of_the_clock() {
    async fn rounds() {
        let case = Case2 {
            agents: 2,
            settings: SettingsPick {
                duplicate: true,
                // One turn for each agent in one hour.
                turns: 0,
                ..no_limits()
            },
            ops: Vec::new(),
            start: Start5::Moderated,
        };
        let mut runner = Runner2::start(&case).await;
        let to = [To::Agent(0)];
        for round in 0..3 {
            runner.step = format!("round {round}");
            runner.advance(3_700 * SECOND).await;
            let before = runner.model.gate.len();
            runner.send(Who::Human, &to, false, None, false).await;
            runner.send(Who::Human, &to, false, None, true).await;
            assert_eq!(
                runner.model.gate.len(),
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
                runner.model.gate.pending_count(0),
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
