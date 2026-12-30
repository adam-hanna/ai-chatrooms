//! #431, issue #563: the peer check of the bus
//! (`docs/design-agent-identity.md`, sections 7.1, 7.2, 7.5 and 11.1).
//!
//! Each test starts the bus with a fake lookup (`start_with` with a lookup,
//! as `BusServer::start_with_lookup`), so the check runs on each system. The
//! fake names the owner of each connection; the identities are real
//! processes (the test process, and children that the test starts and
//! ends), because the bus checks each one with `platform::check` and reads
//! the process table for the learn step. The requests come from the test
//! process; the fake decides which process "holds" them. The test that runs
//! the lookup of the OS with a real child process runs only where the peer
//! check is on (macOS).

use std::process::{Child, Command, Stdio};
use std::sync::Condvar;
use std::sync::atomic::AtomicUsize;

use tokio::io::AsyncWriteExt as _;

use super::*;
use crate::drivers::fake::test_process_peer;

/// Short peer limits, and no other limit that ends during a test.
const PEER_LIMITS: Limits = Limits {
    bind_wait: Duration::from_millis(600),
    lookup: Duration::from_millis(400),
    peer_pending: 2,
    ..LONG_LIMITS
};

/// The longest real time that a test waits for one condition.
const WAIT: Duration = Duration::from_secs(10);

/// What the fake lookup answers.
#[derive(Debug, Clone, Copy)]
enum Owner {
    /// This process holds the connection, when it is a candidate.
    Is(ProcessIdentity),
    /// No candidate holds it.
    Nobody,
    /// The lookup cannot tell (an error of the read, or two holders).
    Fails,
}

/// A fake lookup: a fixed owner, a count of calls, a delay, and a hold that
/// keeps each call until the test lets it go.
struct FakeLookup {
    owner: StdMutex<Owner>,
    /// When not empty: the owner of the next calls, one for each call (read
    /// at the start of the call, before the hold).
    queue: StdMutex<std::collections::VecDeque<Owner>>,
    delay: StdMutex<Duration>,
    calls: AtomicUsize,
    /// The calls that got the parent of the test process as a candidate:
    /// the reads of each process (the parent is never in the tree of a
    /// member of a test).
    wide: AtomicUsize,
    /// The candidates of each call.
    seen: StdMutex<Vec<Vec<ProcessIdentity>>>,
    held: StdMutex<bool>,
    wake: Condvar,
}

impl FakeLookup {
    fn new(owner: Owner) -> Arc<Self> {
        Arc::new(Self {
            owner: StdMutex::new(owner),
            queue: StdMutex::new(std::collections::VecDeque::new()),
            delay: StdMutex::new(Duration::ZERO),
            calls: AtomicUsize::new(0),
            wide: AtomicUsize::new(0),
            seen: StdMutex::new(Vec::new()),
            held: StdMutex::new(false),
            wake: Condvar::new(),
        })
    }

    fn set(&self, owner: Owner) {
        *self.owner.lock().unwrap() = owner;
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn wide(&self) -> usize {
        self.wide.load(Ordering::SeqCst)
    }

    /// The calls that got `identity` as a candidate, but not the parent of
    /// the test process: with `identity` in the tree of the member and no
    /// candidate of the first lookup, the lookups of the tree.
    fn calls_with(&self, identity: ProcessIdentity) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|candidates| candidates.contains(&identity) && !candidates.contains(&parent()))
            .count()
    }

    /// Holds each call until the returned guard is dropped: also when an
    /// assert of the test fails, so that no blocking thread waits for ever.
    fn hold(self: &Arc<Self>) -> Held {
        *self.held.lock().unwrap() = true;
        Held(Arc::clone(self))
    }

    fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.wake.notify_all();
    }
}

/// The hold of a [`FakeLookup`]. The drop releases it.
struct Held(Arc<FakeLookup>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl PeerLookup for FakeLookup {
    fn owner(
        &self,
        candidates: &[ProcessIdentity],
        _client: SocketAddrV4,
        _server: SocketAddrV4,
    ) -> std::io::Result<Option<ProcessIdentity>> {
        let queued = self.queue.lock().unwrap().pop_front();
        self.calls.fetch_add(1, Ordering::SeqCst);
        if candidates.contains(&parent()) {
            self.wide.fetch_add(1, Ordering::SeqCst);
        }
        self.seen.lock().unwrap().push(candidates.to_vec());
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.wake.wait(held).unwrap();
        }
        drop(held);
        let delay = *self.delay.lock().unwrap();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        match queued.unwrap_or(*self.owner.lock().unwrap()) {
            Owner::Is(owner) => Ok(candidates.contains(&owner).then_some(owner)),
            Owner::Nobody => Ok(None),
            Owner::Fails => Err(std::io::Error::other("cannot tell")),
        }
    }
}

/// A bus with a fake lookup and an event channel.
struct Rig {
    fixture: Fixture,
    bus: Arc<BusServer>,
    lookup: Arc<FakeLookup>,
    events: mpsc::Receiver<BusEvent>,
    seen: Seen,
}

impl Rig {
    async fn new(limits: Limits, owner: Owner) -> Self {
        Self::with_events(limits, owner, 64).await
    }

    async fn with_events(limits: Limits, owner: Owner, capacity: usize) -> Self {
        let fixture = Fixture::new().await;
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |draft| Ok(receipt_for(7, draft)));
        let lookup = FakeLookup::new(owner);
        let bus = BusServer::start_with(
            hub,
            fixture.store.clone(),
            0,
            limits,
            Some(Arc::clone(&lookup) as Arc<dyn PeerLookup>),
        )
        .await
        .unwrap();
        let (sender, events) = mpsc::channel(capacity);
        bus.send_events_to(sender);
        Self {
            fixture,
            bus,
            lookup,
            events,
            seen,
        }
    }

    /// A new token of the implementer, with no bind.
    fn token(&self) -> BusUrl {
        BusEndpoints::issue(
            &*self.bus,
            &self.fixture.member_ref(&self.fixture.implementer),
        )
        .unwrap()
    }

    /// A new token of the implementer, bound to `process`.
    fn bound(&self, process: &Arc<PeerProcess>) -> BusUrl {
        let url = self.token();
        url.peer().bind(Arc::clone(process)).unwrap();
        url
    }

    /// Each event so far.
    fn drain(&mut self) -> Vec<BusEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }

    fn member_slots(&self) -> usize {
        self.bus.core.member_requests.lock().unwrap().len()
    }

    fn place_sets(&self) -> usize {
        self.bus.core.peer_places.lock().unwrap().len()
    }
}

/// The status of a `members` call on a new connection.
async fn call(bus: &BusServer, url: &BusUrl) -> u16 {
    let mut stream = connect_raw(bus.local_addr()).await;
    call_on(&mut stream, bus, url).await
}

/// The status of a `members` call on `stream`.
async fn call_on(stream: &mut TcpStream, bus: &BusServer, url: &BusUrl) -> u16 {
    let request = tool_request(bus, url, "members", json!({}));
    stream.write_all(request.as_bytes()).await.unwrap();
    let (head, _) = tokio::time::timeout(WAIT, read_response(stream))
        .await
        .expect("an answer in time");
    head[9..12].parse().unwrap()
}

/// The identity of the test process.
fn me() -> ProcessIdentity {
    test_process_peer().leader()
}

/// The identity of the parent of the test process: a live process that is
/// in the tree of no member of a test.
fn parent() -> ProcessIdentity {
    static PARENT: std::sync::OnceLock<ProcessIdentity> = std::sync::OnceLock::new();
    *PARENT.get_or_init(|| {
        let ppid = platform::facts(std::process::id()).unwrap().ppid;
        platform::facts(ppid).unwrap().identity()
    })
}

/// A refusal event of the implementer.
fn refused(
    fixture: &Fixture,
    reason: PeerRefusal,
    owner: RefusedOwner,
    before_seal: bool,
) -> BusEvent {
    BusEvent::PeerRefused {
        member: fixture.implementer.id.clone(),
        reason,
        owner,
        before_seal,
    }
}

/// A process tree that the test starts: a leader and its direct children.
/// Each process reads its stdin, which the test holds: the drop closes it,
/// so each process ends, and the drop reaps the leader. The test signals no
/// process.
struct Tree {
    leader_child: Child,
    leader: ProcessIdentity,
    children: Vec<ProcessIdentity>,
}

impl Tree {
    /// `/bin/cat`, a direct child of the test process, with no child.
    fn cat() -> Self {
        Self::start(Command::new("/bin/cat"), 0)
    }

    /// `/bin/sh` with `count` (1 or 2) `/bin/cat` children: a launcher that
    /// starts its programs as children. A POSIX shell gives `/dev/null` as
    /// the stdin of a command with `&` when the script has no job control,
    /// unless the command redirects its stdin itself: `<&0` is not such a
    /// redirect in each shell (dash keeps `/dev/null`), so the script copies
    /// stdin to the descriptor 3 first (review of PR #597, P1-1). Without it,
    /// the first `cat` ends at once and the test waits for two children in
    /// vain. `AICHATROOMS_TEST_LAUNCHER_SHELL` selects another shell (for
    /// example `/bin/dash`) for a run on a system whose `/bin/sh` is another
    /// shell.
    fn launcher(count: usize) -> Self {
        let script = match count {
            1 => "/bin/cat >/dev/null; :",
            _ => "exec 3<&0; /bin/cat <&3 >/dev/null & /bin/cat >/dev/null; wait",
        };
        let shell = std::env::var_os("AICHATROOMS_TEST_LAUNCHER_SHELL")
            .unwrap_or_else(|| std::ffi::OsString::from("/bin/sh"));
        let mut command = Command::new(shell);
        command.arg("-c").arg(script);
        Self::start(command, count)
    }

    fn start(mut command: Command, children: usize) -> Self {
        let child = command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let leader = platform::facts(child.id()).unwrap().identity();
        let mut tree = Self {
            leader_child: child,
            leader,
            children: Vec::new(),
        };
        let deadline = std::time::Instant::now() + WAIT;
        while tree.children.len() < children {
            assert!(std::time::Instant::now() < deadline, "the children start");
            std::thread::sleep(Duration::from_millis(10));
            tree.children = platform::children_of(&tree.leader);
        }
        tree
    }

    /// Ends the tree and waits until the leader is gone.
    fn end(mut self) -> ProcessIdentity {
        self.close();
        self.leader
    }

    fn close(&mut self) {
        drop(self.leader_child.stdin.take());
        let _ = self.leader_child.wait();
        let deadline = std::time::Instant::now() + WAIT;
        while self
            .children
            .iter()
            .any(|child| platform::check(child) == IdentityCheck::Same)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.close();
    }
}

/// `true` where the tests can start `/bin/sh` and `/bin/cat`.
fn has_unix_tools() -> bool {
    platform::UNIX_PROCESSES
}

#[tokio::test]
async fn a_bound_token_from_the_bound_process_runs_the_tool() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&test_process_peer());
    let client = connect(&url).await;
    let members = call_tool(&client, "members", json!({})).await;
    assert!(json_of(&members)["members"].is_array());
    let _ = client.cancel().await;
    assert!(rig.lookup.calls() >= 1);
    assert_eq!(rig.drain(), Vec::new());
    assert!(!url.peer().refused());
}

/// Design 11.1: a request from another process gets `404`; no tool runs, the
/// hub gets nothing, no member slot is taken, one event, and the class
/// "other" does not mark the slot.
#[tokio::test]
async fn a_bound_token_from_another_process_gets_404_and_takes_no_member_slot() {
    if !has_unix_tools() {
        return;
    }
    let cat = Tree::cat();
    let process = PeerProcess::new(cat.leader);
    process.seal();
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&process);
    // A send from the test process: the bound process is the `cat`.
    let held = rig.lookup.hold();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move {
            let mut stream = connect_raw(bus.local_addr()).await;
            stream
                .write_all(send_request(&bus, &url).as_bytes())
                .await
                .unwrap();
            let (head, body) = read_response(&mut stream).await;
            (head, body)
        })
    };
    assert!(eventually(|| rig.lookup.calls() == 1).await);
    // In the lookup: a place of the slot, and no member slot.
    assert_eq!(rig.member_slots(), 0);
    assert_eq!(rig.place_sets(), 1);
    drop(held);
    let (head, body) = request.await.unwrap();
    assert!(head.starts_with("http/1.1 404"), "{head}");
    assert!(head.contains("connection: close"), "{head}");
    assert_eq!(body, "");
    assert!(rig.seen.lock().unwrap().is_empty());
    assert_eq!(rig.member_slots(), 0);
    assert!(eventually(|| rig.place_sets() == 0).await);
    // The lookup of the candidates and the lookup of the class.
    assert_eq!(rig.lookup.calls(), 2);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::Other,
            false
        )]
    );
    assert!(!url.peer().refused());
    drop(cat);
}

/// Design 7.1: the peer check comes right after the token check, before
/// the `Host`, `Origin` and method checks. A request of another process
/// with an `Origin` header thus gets the `404` of the peer check, not the
/// `403` of the `Origin` check; from the bound process it gets the `403`.
#[tokio::test]
async fn the_peer_check_comes_before_the_origin_check() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Nobody).await;
    let url = rig.bound(&test_process_peer());
    let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string();
    let request = format!(
        "{}{body}",
        head(&rig.bus, &path_of(&url), body.len()).replacen(
            "\r\n\r\n",
            "\r\norigin: http://example.invalid\r\n\r\n",
            1
        )
    );
    for (owner, status) in [(Owner::Nobody, "404"), (Owner::Is(me()), "403")] {
        rig.lookup.set(owner);
        let mut stream = connect_raw(rig.bus.local_addr()).await;
        stream.write_all(request.as_bytes()).await.unwrap();
        let (head, _) = tokio::time::timeout(WAIT, read_response(&mut stream))
            .await
            .unwrap();
        assert!(head.starts_with(&format!("http/1.1 {status}")), "{head}");
    }
    assert_eq!(rig.drain().len(), 1);
}

/// Design 11.1: an unknown token gets `404` at once, with no wait and no
/// lookup, also with the full bind wait.
#[tokio::test]
async fn an_unknown_token_gets_404_at_once_with_no_lookup() {
    let mut rig = Rig::new(Limits::DEFAULT, Owner::Is(me())).await;
    let url = rig.token();
    BusEndpoints::revoke(&*rig.bus, &rig.fixture.implementer.id);
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(start.elapsed() < BIND_WAIT / 4, "{:?}", start.elapsed());
    assert_eq!(rig.lookup.calls(), 0);
    assert_eq!(rig.drain(), Vec::new());
}

/// Design 11.1: a token with no bind waits for the bind; a bind in the wait
/// lets the request run.
#[tokio::test]
async fn a_token_with_no_bind_waits_for_the_bind() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.token();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!request.is_finished());
    url.peer().bind(PeerProcess::own_process()).unwrap();
    assert_eq!(request.await.unwrap(), 200);
    assert_eq!(rig.drain(), Vec::new());
}

/// Design 11.1: no bind in the wait gives `404` after the bind wait, the
/// reason "not bound", the class "unknown" and the mark.
#[tokio::test]
async fn a_token_with_no_bind_gets_404_after_the_bind_wait() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.token();
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &url).await, 404);
    let waited = start.elapsed();
    assert!(waited >= PEER_LIMITS.bind_wait, "{waited:?}");
    assert!(waited < PEER_LIMITS.bind_wait * 3, "{waited:?}");
    assert_eq!(rig.lookup.calls(), 0);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::NotBound,
            RefusedOwner::Unknown,
            true
        )]
    );
    assert!(url.peer().refused());
    // A new bind clears the mark (#562), and the request passes.
    url.peer().bind(PeerProcess::own_process()).unwrap();
    assert!(!url.peer().refused());
    assert_eq!(call(&rig.bus, &url).await, 200);
}

/// Note 3 of the review of #586: a revoke during the bind wait. The bind of
/// the old slot (a driver keeps its `BusUrl`) then wakes the request, but it
/// gets the `404` of an unknown token, with no event.
#[tokio::test]
async fn a_revoke_during_the_bind_wait_refuses_with_no_event() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.token();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    BusEndpoints::revoke(&*rig.bus, &rig.fixture.implementer.id);
    url.peer().bind(PeerProcess::own_process()).unwrap();
    assert_eq!(request.await.unwrap(), 404);
    assert_eq!(rig.lookup.calls(), 0);
    assert_eq!(rig.drain(), Vec::new());
}

/// Note 3: a revoke during the lookup.
#[tokio::test]
async fn a_revoke_during_the_lookup_refuses_with_no_event() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&PeerProcess::own_process());
    let held = rig.lookup.hold();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    assert!(eventually(|| rig.lookup.calls() == 1).await);
    BusEndpoints::revoke(&*rig.bus, &rig.fixture.implementer.id);
    drop(held);
    assert_eq!(request.await.unwrap(), 404);
    assert_eq!(rig.drain(), Vec::new());
}

/// Design 11.1: `MAX_PEER_PENDING` + 1 requests of one token: the last one
/// waits for a place and passes when a place frees in the bind wait.
#[tokio::test]
async fn a_request_over_the_places_waits_for_a_free_place() {
    let rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&PeerProcess::own_process());
    let held = rig.lookup.hold();
    let mut requests = Vec::new();
    for _ in 0..=PEER_LIMITS.peer_pending {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        requests.push(tokio::spawn(async move { call(&bus, &url).await }));
    }
    // Two requests in the lookup; the third waits for a place.
    assert!(eventually(|| rig.lookup.calls() == PEER_LIMITS.peer_pending).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.lookup.calls(), PEER_LIMITS.peer_pending);
    assert_eq!(rig.member_slots(), 0);
    drop(held);
    for request in requests {
        assert_eq!(request.await.unwrap(), 200);
    }
    assert!(eventually(|| rig.place_sets() == 0).await);
}

/// Design 11.1: when no place frees, the last request gets `404` at the
/// bind wait from its start, with the reason "unknown".
#[tokio::test]
async fn a_request_with_no_free_place_gets_404_at_the_bind_wait() {
    // A lookup limit over the bind wait: the two requests in the lookup
    // hold their places over the whole bind wait of the third one.
    let limits = Limits {
        bind_wait: Duration::from_millis(300),
        lookup: WAIT,
        ..PEER_LIMITS
    };
    let mut rig = Rig::new(limits, Owner::Is(me())).await;
    let url = rig.bound(&PeerProcess::own_process());
    let held = rig.lookup.hold();
    let mut requests = Vec::new();
    for _ in 0..limits.peer_pending {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        requests.push(tokio::spawn(async move { call(&bus, &url).await }));
    }
    assert!(eventually(|| rig.lookup.calls() == limits.peer_pending).await);
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &url).await, 404);
    let waited = start.elapsed();
    assert!(waited >= limits.bind_wait, "{waited:?}");
    assert!(waited < limits.bind_wait * 3, "{waited:?}");
    assert_eq!(rig.lookup.calls(), limits.peer_pending);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::Unknown,
            RefusedOwner::Unknown,
            true
        )]
    );
    drop(held);
    for request in requests {
        assert_eq!(request.await.unwrap(), 200);
    }
    assert!(eventually(|| rig.place_sets() == 0).await);
}

/// Note 7 of the review of #586: the places are for each bind slot, so the
/// waiters of a revoked token do not hold the places of the new token.
#[tokio::test]
async fn the_waiters_of_a_revoked_token_do_not_block_the_new_token() {
    let rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let old = rig.token();
    let mut waiters = Vec::new();
    for _ in 0..PEER_LIMITS.peer_pending {
        let bus = Arc::clone(&rig.bus);
        let url = old.clone();
        waiters.push(tokio::spawn(async move { call(&bus, &url).await }));
    }
    assert!(eventually(|| rig.place_sets() == 1).await);
    let new = rig.bound(&PeerProcess::own_process());
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &new).await, 200);
    assert!(
        start.elapsed() < PEER_LIMITS.bind_wait,
        "{:?}",
        start.elapsed()
    );
    for waiter in waiters {
        assert_eq!(waiter.await.unwrap(), 404);
    }
}

/// Design 11.1: a lookup error and a lookup over the limit refuse (fail
/// closed), with the class "unknown", which marks the slot.
#[tokio::test]
async fn a_lookup_error_or_a_slow_lookup_refuses() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Fails).await;
    let url = rig.bound(&PeerProcess::own_process());
    assert_eq!(call(&rig.bus, &url).await, 404);
    let unknown = refused(
        &rig.fixture,
        PeerRefusal::Unknown,
        RefusedOwner::Unknown,
        true,
    );
    assert_eq!(rig.drain(), std::slice::from_ref(&unknown));
    assert!(url.peer().refused());

    let url = rig.bound(&PeerProcess::own_process());
    rig.lookup.set(Owner::Is(me()));
    *rig.lookup.delay.lock().unwrap() = PEER_LIMITS.lookup * 2;
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(
        start.elapsed() < PEER_LIMITS.lookup * 2,
        "{:?}",
        start.elapsed()
    );
    assert_eq!(rig.drain(), [unknown]);
    assert!(url.peer().refused());
    *rig.lookup.delay.lock().unwrap() = Duration::ZERO;
}

/// Design 11.1: a bound process that is gone, or whose pid another process
/// has now, gets `404` with no lookup.
#[tokio::test]
async fn a_bound_process_that_is_gone_or_reused_gets_404() {
    if !has_unix_tools() {
        return;
    }
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let gone = Tree::cat().end();
    let url = rig.bound(&PeerProcess::new(gone));
    rig.lookup.set(Owner::Is(gone));
    assert_eq!(call(&rig.bus, &url).await, 404);
    let reused = ProcessIdentity {
        pid: me().pid,
        started_at_us: me().started_at_us + 1,
    };
    let url = rig.bound(&PeerProcess::new(reused));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(rig.lookup.calls(), 0);
    let gone_event = refused(&rig.fixture, PeerRefusal::Gone, RefusedOwner::Unknown, true);
    assert_eq!(rig.drain(), [gone_event.clone(), gone_event]);
}

/// The fake launcher, test 1 of the list of the launcher tests in
/// `docs/drivers.md` (section "The bus identity (#431)"): the launcher
/// replaced itself (the leader connects). The leader passes, and only the
/// leader passes after it.
#[tokio::test]
async fn launcher_1_the_leader_that_connects_passes() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    let rig = Rig::new(PEER_LIMITS, Owner::Is(tree.leader)).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 200);
    assert_eq!(process.state(), PeerState::Bound(tree.leader));
    // The child after the learn of the leader: refused, in the tree.
    rig.lookup.set(Owner::Is(tree.children[0]));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(url.peer().refused());
}

/// Test 2: one child connects before the seal: it is learned and bound;
/// later requests of the child pass; a request of the launcher after the
/// learn gets `404` (class "in the tree").
#[tokio::test]
async fn launcher_2_a_child_before_the_seal_is_learned() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let child = tree.children[0];
    let process = PeerProcess::new(tree.leader);
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(child)).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 200);
    assert_eq!(process.state(), PeerState::Bound(child));
    process.seal();
    assert_eq!(call(&rig.bus, &url).await, 200);
    rig.lookup.set(Owner::Is(tree.leader));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::InTree,
            false
        )]
    );
    assert!(url.peer().refused());
}

/// Test 3: a child that connects only after the seal (nothing learned):
/// `404`. The leader still passes.
#[tokio::test]
async fn launcher_3_a_child_after_the_seal_is_refused() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    process.seal();
    let rig = Rig::new(PEER_LIMITS, Owner::Is(tree.children[0])).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(url.peer().refused());
    rig.lookup.set(Owner::Is(tree.leader));
    assert_eq!(call(&rig.bus, &url).await, 200);
}

/// Test 4: the connecting program is a grandchild (a shim): `404`, class
/// "in the tree", and the mark that the start check of the driver reads.
#[tokio::test]
async fn launcher_4_a_grandchild_is_refused() {
    if !has_unix_tools() {
        return;
    }
    // The test process starts the `sh`, which starts the `cat`: with the
    // test process as the leader, the `cat` is a grandchild.
    let tree = Tree::launcher(1);
    let process = PeerProcess::own_process();
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(tree.children[0])).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(process.state(), PeerState::Learning);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::InTree,
            true
        )]
    );
    assert!(url.peer().refused());
}

/// Test 5: two children connect before the seal: only the first one is
/// learned, and the second one gets `404`.
#[tokio::test]
async fn launcher_5_of_two_children_only_the_first_is_learned() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(2);
    let (first, second) = (tree.children[0], tree.children[1]);
    let process = PeerProcess::new(tree.leader);
    let rig = Rig::new(PEER_LIMITS, Owner::Is(first)).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 200);
    rig.lookup.set(Owner::Is(second));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(process.state(), PeerState::Bound(first));
    rig.lookup.set(Owner::Is(first));
    assert_eq!(call(&rig.bus, &url).await, 200);
}

/// The learn step, a race (review of the lookup: a refusal, never a
/// second pass): two children of the leader connect at the same time
/// before the seal, and both lookups name a candidate. Only the first learn
/// passes; the other request gets `404` with the class "in the tree".
#[tokio::test]
async fn of_two_learns_at_the_same_time_only_one_passes() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(2);
    let (first, second) = (tree.children[0], tree.children[1]);
    let process = PeerProcess::new(tree.leader);
    let mut rig = Rig::new(PEER_LIMITS, Owner::Nobody).await;
    let url = rig.bound(&process);
    rig.lookup
        .queue
        .lock()
        .unwrap()
        .extend([Owner::Is(first), Owner::Is(second)]);
    let held = rig.lookup.hold();
    let mut requests = Vec::new();
    for _ in 0..2 {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        requests.push(tokio::spawn(async move { call(&bus, &url).await }));
    }
    assert!(eventually(|| rig.lookup.calls() == 2).await);
    drop(held);
    let mut statuses = Vec::new();
    for request in requests {
        statuses.push(request.await.unwrap());
    }
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 404]);
    let PeerState::Bound(learned) = process.state() else {
        panic!("one owner is learned");
    };
    assert!(learned == first || learned == second);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::InTree,
            true
        )]
    );
}

/// The learn step: an owner outside the tree is not learned (class
/// "other"), and the state stays `Learning`.
#[tokio::test]
async fn an_owner_outside_the_tree_is_not_learned() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(process.state(), PeerState::Learning);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::Other,
            true
        )]
    );
    assert!(!url.peer().refused());
    // No owner that the app can read: the class "unknown". A new token, as
    // only the first refusal of a slot and phase gets a class.
    rig.lookup.set(Owner::Nobody);
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::OtherProcess,
            RefusedOwner::Unknown,
            true
        )]
    );
    assert!(url.peer().refused());
}

/// Design 11.1, the cache: one lookup for each pair of connection and bound
/// identity; another bound identity on the same connection needs its own
/// lookup, and a proof of one never counts for the other.
#[tokio::test]
async fn the_cache_holds_one_proof_for_each_pair_of_connection_and_identity() {
    if !has_unix_tools() {
        return;
    }
    let rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let mine = rig.bound(&test_process_peer());
    let mut stream = connect_raw(rig.bus.local_addr()).await;
    assert_eq!(call_on(&mut stream, &rig.bus, &mine).await, 200);
    assert_eq!(call_on(&mut stream, &rig.bus, &mine).await, 200);
    assert_eq!(rig.lookup.calls(), 1);
    // A new connection: a new lookup.
    assert_eq!(call(&rig.bus, &mine).await, 200);
    assert_eq!(rig.lookup.calls(), 2);
    // Another member, bound to another process (a second CLI process), on
    // the proven connection: a new lookup, and a refusal.
    let cat = Tree::cat();
    let other_process = PeerProcess::new(cat.leader);
    other_process.seal();
    let other =
        BusEndpoints::issue(&*rig.bus, &rig.fixture.member_ref(&rig.fixture.reviewer)).unwrap();
    other.peer().bind(Arc::clone(&other_process)).unwrap();
    assert_eq!(call_on(&mut stream, &rig.bus, &other).await, 404);
    assert!(rig.lookup.calls() > 2);
}

/// Design 11.1: a new bind on the same connection needs a new lookup (the
/// #490 retry: the first process ended).
#[tokio::test]
async fn a_new_bind_needs_a_new_lookup_on_a_proven_connection() {
    if !has_unix_tools() {
        return;
    }
    let first = Tree::cat();
    let rig = Rig::new(PEER_LIMITS, Owner::Is(first.leader)).await;
    let url = rig.bound(&PeerProcess::new(first.leader));
    let mut stream = connect_raw(rig.bus.local_addr()).await;
    assert_eq!(call_on(&mut stream, &rig.bus, &url).await, 200);
    assert_eq!(rig.lookup.calls(), 1);
    first.end();
    url.peer().bind(PeerProcess::own_process()).unwrap();
    rig.lookup.set(Owner::Is(me()));
    assert_eq!(call_on(&mut stream, &rig.bus, &url).await, 200);
    assert_eq!(rig.lookup.calls(), 2);
}

/// Note 4 of the review of #586: a new bind of the slot during the lookup.
/// The learn passes for the old process, but the slot holds another one:
/// `404`.
#[tokio::test]
async fn a_new_bind_during_the_lookup_refuses() {
    if !has_unix_tools() {
        return;
    }
    let first = Tree::cat();
    let old = PeerProcess::new(first.leader);
    old.seal();
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(first.leader)).await;
    let url = rig.bound(&old);
    let held = rig.lookup.hold();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    assert!(eventually(|| rig.lookup.calls() == 1).await);
    first.end();
    url.peer().bind(PeerProcess::own_process()).unwrap();
    drop(held);
    assert_eq!(request.await.unwrap(), 404);
    // The refusal is of the old process: it does not mark the slot of the
    // new one, and it is not reported (review of PR #597, P3-1).
    assert!(rig.drain().is_empty());
    assert!(!url.peer().refused());
}

/// Design 11.1: a revoke, then a request on an open connection that was
/// proven: `404`.
#[tokio::test]
async fn a_revoked_token_on_a_proven_connection_gets_404() {
    let rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&test_process_peer());
    let mut stream = connect_raw(rig.bus.local_addr()).await;
    assert_eq!(call_on(&mut stream, &rig.bus, &url).await, 200);
    BusEndpoints::revoke(&*rig.bus, &rig.fixture.implementer.id);
    assert_eq!(call_on(&mut stream, &rig.bus, &url).await, 404);
}

/// Design 11.1: a full event channel drops the event, and the request still
/// gets its answer at once. The warning comes one time for each token.
#[tokio::test]
async fn a_full_event_channel_drops_the_event_and_the_answer_comes_at_once() {
    let mut rig = Rig::with_events(PEER_LIMITS, Owner::Fails, 1).await;
    let url = rig.bound(&PeerProcess::own_process());
    assert_eq!(call(&rig.bus, &url).await, 404);
    let start = Instant::now();
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(
        start.elapsed() < PEER_LIMITS.lookup,
        "{:?}",
        start.elapsed()
    );
    assert_eq!(rig.drain().len(), 1);
    // One report for each slot, record and phase: the first refusal only.
    let core = &rig.bus.core;
    let slot = Arc::new(BusPeer::default());
    let process = PeerProcess::own_process();
    let other = ReportKey::Class(RefusedOwner::Other);
    assert!(core.claim_report(&slot, Some(&process), false, other));
    assert!(!core.claim_report(&slot, Some(&process), false, other));
    assert!(core.claim_report(&slot, Some(&process), true, other));
    assert!(!core.claim_report(&slot, Some(&process), true, other));
    assert!(core.claim_report(&slot, None, false, other));
    assert!(core.claim_report(&slot, Some(&PeerProcess::own_process()), false, other));
    assert!(core.claim_report(&Arc::new(BusPeer::default()), Some(&process), false, other));
    // One report for each class, and one read of each process.
    for key in [
        ReportKey::Class(RefusedOwner::InTree),
        ReportKey::Class(RefusedOwner::Unknown),
        ReportKey::WideRead,
    ] {
        assert!(core.claim_report(&slot, Some(&process), false, key));
        assert!(!core.claim_report(&slot, Some(&process), false, key));
    }
}

/// Review of PR #597, P2-1, and review round 2, P1-1 (design 7.5 and
/// 11.1): many refused requests of one token give at most one warning and
/// one event for each class in each phase (before the seal, after the
/// seal), whatever their order, and only one read of each process for each
/// phase. Each request still gets `404`. The classes: "other" (a copy in
/// another process, from the one read of each process), "unknown" (a
/// lookup error) and "in the tree" (a grandchild of the leader, where the
/// test can start one), then a request that no process of the tree holds
/// (no class).
#[tokio::test]
async fn many_refusals_give_one_report_and_one_wide_lookup_for_each_phase() {
    let logs = crate::logging::capture(tracing::Level::WARN);
    let mut rig = Rig::new(PEER_LIMITS, Owner::Nobody).await;
    let process = PeerProcess::own_process();
    let url = rig.bound(&process);
    let tree = has_unix_tools().then(|| Tree::launcher(1));
    const COUNT: usize = 20;
    let mut expected = Vec::new();
    let mut requests = 0;
    for after_seal in [false, true] {
        if after_seal {
            process.seal();
        }
        let mut owners = vec![
            (
                Owner::Is(parent()),
                Some((PeerRefusal::OtherProcess, RefusedOwner::Other)),
            ),
            (
                Owner::Fails,
                Some((PeerRefusal::Unknown, RefusedOwner::Unknown)),
            ),
        ];
        if let Some(tree) = &tree {
            owners.push((
                Owner::Is(tree.children[0]),
                Some((PeerRefusal::OtherProcess, RefusedOwner::InTree)),
            ));
        }
        owners.push((Owner::Nobody, None));
        for (owner, report) in owners {
            rig.lookup.set(owner);
            for _ in 0..COUNT {
                assert_eq!(call(&rig.bus, &url).await, 404);
                requests += 1;
            }
            if let Some((reason, class)) = report {
                expected.push(refused(&rig.fixture, reason, class, !after_seal));
            }
        }
        // One read of each process in the phase.
        assert_eq!(rig.lookup.wide(), usize::from(after_seal) + 1);
    }
    // At most one more lookup for each request than the lookup of the
    // candidates: the read of each process or the lookup of the tree.
    assert!(rig.lookup.calls() <= 2 * requests, "{}", rig.lookup.calls());
    // The lookup of the tree runs for each later refusal with no candidate
    // of the class "other" (19 in each phase), and for the first one of a
    // process of the tree; after the report "in the tree" of the phase it
    // does not run again (review round 3 of PR #597, P3-3): not for the 19
    // later requests of that process, and not for the 20 with no owner.
    if let Some(tree) = &tree {
        assert_eq!(rig.lookup.calls_with(tree.children[0]), 2 * COUNT);
    }
    assert_eq!(rig.drain(), expected);
    let text = logs.text();
    assert_eq!(
        text.matches("the bus refused a request with the token of a member")
            .count(),
        expected.len(),
        "{text}"
    );
    assert!(!text.contains(&token_of(&url)), "{text}");
    // A new bind (a new record) has its own first refusal.
    let again = rig.bound(&PeerProcess::own_process());
    assert_eq!(call(&rig.bus, &again).await, 404);
    assert_eq!(rig.drain().len(), 1);
}

/// Review round 2 of PR #597, P1-1, case 1: a report of the class "other"
/// (a copy of the token in another process) does not take the report of a
/// later lookup error after the seal: the event of the class "unknown"
/// comes, and the slot gets the mark.
#[tokio::test]
async fn an_other_report_does_not_hide_a_later_unknown_report() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(parent())).await;
    let process = PeerProcess::own_process();
    process.seal();
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(!url.peer().refused());
    rig.lookup.set(Owner::Fails);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(
        rig.drain(),
        [
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Other,
                false
            ),
            refused(
                &rig.fixture,
                PeerRefusal::Unknown,
                RefusedOwner::Unknown,
                false
            ),
        ]
    );
    assert!(url.peer().refused());
}

/// Review round 2 of PR #597, P1-1, case 2: after a report of the class
/// "other", a child of the sealed bound process (no candidate after the
/// seal) still gets the class "in the tree", its event and the mark.
#[tokio::test]
async fn an_other_report_does_not_hide_a_later_process_of_the_tree() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    process.seal();
    // The test process is the parent of the leader: outside the tree.
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(!url.peer().refused());
    rig.lookup.set(Owner::Is(tree.children[0]));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(
        rig.drain(),
        [
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Other,
                false
            ),
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::InTree,
                false
            ),
        ]
    );
    assert!(url.peer().refused());
}

/// Review round 2 of PR #597, P1-1, case 3 (design 11.1, a CLI that
/// connects through a shim): before the seal, after a report of the class
/// "other", the connection of the CLI itself through a grandchild of the
/// leader (no candidate) gets the class "in the tree", its event and the
/// mark, so the failed start check of the driver names the cause.
#[tokio::test]
async fn an_other_report_does_not_hide_the_cause_of_a_failed_start() {
    if !has_unix_tools() {
        return;
    }
    // The test process starts the `sh`, which starts the `cat`: with the
    // test process as the leader, the `cat` is a grandchild.
    let tree = Tree::launcher(1);
    let process = PeerProcess::own_process();
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(parent())).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(!url.peer().refused());
    rig.lookup.set(Owner::Is(tree.children[0]));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(process.state(), PeerState::Learning);
    assert_eq!(
        rig.drain(),
        [
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Other,
                true
            ),
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::InTree,
                true
            ),
        ]
    );
    assert!(url.peer().refused());
    // The text of the failed start check, as the drivers make it.
    let message = crate::bus_mcp::with_peer_cause(
        "The bus MCP server did not connect.".to_owned(),
        url.peer().refused(),
    );
    assert!(
        message.ends_with(crate::bus_mcp::PEER_REFUSED_CAUSE),
        "{message}"
    );
}

/// Review round 3 of PR #597, P3-1: when the record is bound to a learned
/// child, a later refusal of the leader (no candidate then) still gets the
/// class "in the tree", its report and the mark, also after a report of the
/// class "other".
#[tokio::test]
async fn the_leader_of_a_learned_child_stays_in_the_tree() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(tree.children[0])).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 200);
    assert_eq!(process.state(), PeerState::Bound(tree.children[0]));
    // The test process is the parent of the leader: outside the tree.
    rig.lookup.set(Owner::Is(me()));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(!url.peer().refused());
    rig.lookup.set(Owner::Is(tree.leader));
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(
        rig.drain(),
        [
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Other,
                true
            ),
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::InTree,
                true
            ),
        ]
    );
    assert!(url.peer().refused());
}

/// Review round 3 of PR #597, P3-2 (design 7.5): a lookup error in the tree
/// of the member gives the class "unknown", its report and the mark.
#[tokio::test]
async fn a_lookup_error_in_the_tree_gives_the_class_unknown() {
    if !has_unix_tools() {
        return;
    }
    // A tree below the test process: the `sh` and its `cat`.
    let _tree = Tree::launcher(1);
    let process = PeerProcess::own_process();
    process.seal();
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(parent())).await;
    let url = rig.bound(&process);
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert!(!url.peer().refused());
    // No owner among the candidates, then an error of the lookup of the
    // tree.
    rig.lookup
        .queue
        .lock()
        .unwrap()
        .extend([Owner::Nobody, Owner::Fails]);
    let before = rig.lookup.calls();
    assert_eq!(call(&rig.bus, &url).await, 404);
    assert_eq!(rig.lookup.calls(), before + 2);
    assert_eq!(
        rig.drain(),
        [
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Other,
                false
            ),
            refused(
                &rig.fixture,
                PeerRefusal::OtherProcess,
                RefusedOwner::Unknown,
                false
            ),
        ]
    );
    assert!(url.peer().refused());
}

/// Review of PR #597, P3-1: a lookup that passed its limit changes nothing
/// after it ends: the owner that it finds later is not learned.
#[tokio::test]
async fn a_lookup_after_its_limit_learns_nothing() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::launcher(1);
    let process = PeerProcess::new(tree.leader);
    let rig = Rig::new(PEER_LIMITS, Owner::Is(tree.children[0])).await;
    let url = rig.bound(&process);
    let held = rig.lookup.hold();
    assert_eq!(call(&rig.bus, &url).await, 404);
    drop(held);
    // The blocking thread of the lookup ends now. Give it time to learn, if
    // it could.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(process.state(), PeerState::Learning);
    assert_eq!(call(&rig.bus, &url).await, 200);
    assert_eq!(process.state(), PeerState::Bound(tree.children[0]));
}

/// M6 of the review of PR #597: the leader ends during the lookup, and the
/// lookup names it (the table was read before the end): `404` with the
/// reason "gone", and nothing is learned.
#[tokio::test]
async fn a_leader_that_ends_during_the_lookup_is_not_learned() {
    if !has_unix_tools() {
        return;
    }
    let tree = Tree::cat();
    let leader = tree.leader;
    let process = PeerProcess::new(leader);
    let limits = Limits {
        lookup: WAIT,
        ..PEER_LIMITS
    };
    let mut rig = Rig::new(limits, Owner::Is(leader)).await;
    let url = rig.bound(&process);
    let held = rig.lookup.hold();
    let request = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    assert!(eventually(|| rig.lookup.calls() == 1).await);
    tree.end();
    drop(held);
    assert_eq!(request.await.unwrap(), 404);
    assert_eq!(process.state(), PeerState::Learning);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::Gone,
            RefusedOwner::Unknown,
            true
        )]
    );
}

/// M21 of the review of PR #597: the wait for a place and the wait for the
/// bind have one deadline. A request that waited for a place gets `404` at
/// the bind wait from its start, also when the bind comes later in a
/// second wait of the same length.
#[tokio::test]
async fn the_place_and_the_bind_have_one_deadline() {
    let limits = Limits {
        bind_wait: Duration::from_millis(400),
        peer_pending: 1,
        ..PEER_LIMITS
    };
    let rig = Rig::new(limits, Owner::Is(me())).await;
    let url = rig.token();
    // The first request takes the one place and waits for the bind.
    let first = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    assert!(eventually(|| rig.place_sets() == 1).await);
    // The second request waits for the place.
    let start = Instant::now();
    let second = {
        let bus = Arc::clone(&rig.bus);
        let url = url.clone();
        tokio::spawn(async move { call(&bus, &url).await })
    };
    // The bind comes after the deadline of the second request, but in the
    // bind wait that a new deadline at the free place would give.
    tokio::time::sleep(limits.bind_wait * 3 / 2).await;
    url.peer().bind(PeerProcess::own_process()).unwrap();
    assert_eq!(first.await.unwrap(), 404);
    assert_eq!(second.await.unwrap(), 404);
    assert!(
        start.elapsed() < limits.bind_wait * 3,
        "{:?}",
        start.elapsed()
    );
    assert_eq!(rig.lookup.calls(), 0);
}

/// M23 of the review of PR #597: a request with no address of its
/// connection cannot be checked: a refusal with the class "unknown", with
/// no lookup.
#[tokio::test]
async fn a_request_with_no_address_is_refused() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let url = rig.bound(&PeerProcess::own_process());
    let (member, slot) = rig.bus.core.tokens.resolve(&token_of(&url)).unwrap();
    let path = path_of(&url);
    let no_address = Connection::new(None, None);
    for connection in [None, Some(&no_address)] {
        let check = PeerCheck {
            core: &rig.bus.core,
            limits: &PEER_LIMITS,
            lookup: Arc::clone(&rig.lookup) as Arc<dyn PeerLookup>,
            member: &member,
            slot: &slot,
            path: &path,
        };
        assert!(!check_peer(check, connection).await);
    }
    assert_eq!(rig.lookup.calls(), 0);
    assert_eq!(
        rig.drain(),
        [refused(
            &rig.fixture,
            PeerRefusal::Unknown,
            RefusedOwner::Unknown,
            true
        )]
    );
}

/// `docs/drivers.md`, "For issues #562 and #563", with the fake lookup on
/// each system: a `GET` with a live token from the bound process gets `405`,
/// and the bind and the seal do not change. A `GET` with the token and a
/// suffix in the path gets `404` with no lookup and no place.
#[tokio::test]
async fn a_get_passes_the_peer_check_and_changes_nothing() {
    let mut rig = Rig::new(PEER_LIMITS, Owner::Is(me())).await;
    let process = PeerProcess::own_process();
    process.seal();
    let url = rig.bound(&process);
    let client = reqwest::Client::new();
    let response = client
        .get(url.expose())
        .header("accept", "application/json, text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(rig.lookup.calls(), 1);
    assert!(Arc::ptr_eq(&url.peer().bound().unwrap(), &process));
    assert!(process.is_sealed());
    assert_eq!(process.state(), PeerState::Bound(me()));
    let response = client
        .get(format!("{}/x", url.expose()))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(rig.lookup.calls(), 1);
    assert_eq!(rig.place_sets(), 0);
    assert!(rig.drain().is_empty());
    assert!(!url.peer().refused());
}

/// Design 11.1: `BusServer::start` runs the peer check only where
/// `platform::PEER_CHECK_ON` is true. Where it is off, a token with no bind
/// works at once, as in v0.1.0.
#[tokio::test]
async fn start_checks_peers_only_where_the_check_is_on() {
    let fixture = Fixture::new().await;
    let (bus, _seen) = server(&fixture).await;
    assert_eq!(bus.checks_peers(), platform::PEER_CHECK_ON);
    let url = BusEndpoints::issue(&*bus, &fixture.member_ref(&fixture.implementer)).unwrap();
    if platform::PEER_CHECK_ON {
        return;
    }
    let start = Instant::now();
    assert_eq!(call(&bus, &url).await, 200);
    assert!(start.elapsed() < BIND_WAIT / 2, "{:?}", start.elapsed());
}

/// The lookup of the OS, where the peer check is on (macOS): a real child
/// process that holds the connection. With the token bound to the test
/// process, the child is refused; with the token bound to the child, its
/// request passes. Each request goes through the stdin of `nc`.
#[tokio::test]
async fn the_lookup_of_the_os_finds_the_real_owner() {
    if !platform::PEER_CHECK_ON {
        return;
    }
    let fixture = Fixture::new().await;
    let (bus, _seen) = server(&fixture).await;
    assert!(bus.checks_peers());

    // The token of the test process (sealed): a request of the child.
    let url = bus
        .issue_bound(&fixture.member_ref(&fixture.implementer))
        .unwrap();
    let (status, _) = nc_call(&bus, &url, false).await;
    assert_eq!(status, 404);
    assert!(
        url.peer().refused(),
        "the child is in the tree of the test process"
    );

    // A token bound to the child itself: its request passes.
    let url = BusEndpoints::issue(&*bus, &fixture.member_ref(&fixture.reviewer)).unwrap();
    let (status, child) = nc_call(&bus, &url, true).await;
    assert_eq!(status, 200, "the child {child:?}");
}

/// Starts `/usr/bin/nc` to the bus, binds `url` to it when `bind_child` is
/// set (a sealed record of the child), writes one `members` call to its
/// stdin, and reads the status from its stdout. The reads block, so they
/// run on a blocking thread: the bus runs on the runtime of the test.
async fn nc_call(bus: &BusServer, url: &BusUrl, bind_child: bool) -> (u16, ProcessIdentity) {
    let addr = bus.local_addr();
    let request = tool_request(bus, url, "members", json!({}));
    let url = url.clone();
    tokio::task::spawn_blocking(move || nc_blocking(addr, &url, &request, bind_child))
        .await
        .unwrap()
}

fn nc_blocking(
    addr: SocketAddr,
    url: &BusUrl,
    request: &str,
    bind_child: bool,
) -> (u16, ProcessIdentity) {
    use std::io::{Read as _, Write as _};
    // `-w`: `nc` ends after 10 s with no data, so a test with no answer
    // does not hang.
    let mut child = Command::new("/usr/bin/nc")
        .arg("-n")
        .arg("-w")
        .arg("10")
        .arg(addr.ip().to_string())
        .arg(addr.port().to_string())
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let identity = platform::facts(child.id()).unwrap().identity();
    if bind_child {
        let process = PeerProcess::new(identity);
        process.seal();
        url.peer().bind(process).unwrap();
    }
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n") {
        if stdout.read(&mut byte).unwrap() == 0 {
            break;
        }
        head.push(byte[0]);
    }
    // The child is ours and not yet reaped, so its pid is still its own.
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let head = String::from_utf8_lossy(&head).to_lowercase();
    (head[9..12].parse().unwrap(), identity)
}
