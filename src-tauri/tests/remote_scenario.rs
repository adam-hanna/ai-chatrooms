//! Phone issue 4.3: the scenario test of the whole path
//! (`docs/design-phone.md`, sections 6, 11 and 21.1).
//!
//! The real client of the shared crate (issue 1.2, `Link` on `IrohNetwork`)
//! pairs with the real core (a `FakeProvider` and the real bus over HTTP),
//! the real remote service and its bridge, and does what a person does with
//! the phone app: the wizard with `list_folders`, a message, an approval
//! with a wide rule, the switch of #500, a decision, a setting that a second
//! phone sees, a break in a change, Turn off and Turn on, a restart of the
//! app, a removal that waits, and the removal of the phone. The second test
//! is a phone on a slow link.
//!
//! No public relay, no lookup service and no network beyond 127.0.0.1. The
//! key stores are in memory (`MemoryStore`), and the questions of the OS
//! are `ScriptedOs`. The hook of the bridge makes each order that a step
//! needs; no step uses a sleep to make an order. Each wait has a bound.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic."
)]

mod common;
mod remote_rig;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{COMMAND_NAMES, FolderQuery, OUTSIDE_ROOTS, post_message_with};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::ShellRequest;
use ai_chatrooms::drivers::fake::{
    FakeBus, FakeControl, FakeDecision, FakeProvider, FakeScript, FakeStep, FakeTurn,
};
use ai_chatrooms::events::{CORE_RESYNC, DATA_CHANGED, EventSink, MESSAGE_APPENDED, RecordingSink};
use ai_chatrooms::model::{
    ApprovalAnswer, DecisionDraft, MemberId, MemberState, MessageDraft, ModeratorSettings,
    NewAgent, NewModerator, NewRoom, PermissionId, PermissionPreset, ProviderId, RoomId,
    RoomSettings,
};
use ai_chatrooms::remote::bridge::{self, BridgeParts, Hook, Step};
use ai_chatrooms::remote::endpoint::{Limits, NetConfig};
use ai_chatrooms::remote::notices::{Answer, OsCall, ScriptedOs};
use ai_chatrooms::remote::pairing::test_phone::{self, PhoneLink};
use ai_chatrooms::remote::phones::{
    LaneLimits, NEW_PHONE_NOTICE, REMOVAL_PENDING_NOTICE, REMOVED_NOTICE,
};
use ai_chatrooms::remote::{Parts, RemoteService, settings_with, stop_service};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, UpdateHold};
use aichatrooms_remote::client::{
    CallError, CallRequest, EndpointPlan, IrohNetwork, Link, LinkConfig, LinkEvent, SystemClock,
    begin_pairing,
};
use aichatrooms_remote::identity::{self, MemoryStore};
use aichatrooms_remote::paired::PairedList;
use aichatrooms_remote::pairing::short_key;
use aichatrooms_remote::surface;
use aichatrooms_remote::view::{LinkState, Reason, RemoteAccessChange, RemoteState};
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, Call, Confirmation, FrameError, Push, REPLY_FRAME_MAX, Reply,
};
use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMode, SecretKey};
use remote_rig::{APP, PROVIDER, Ports, WAIT, guard, port_frees, until};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};

/// The bound of a step that must not wait ("Turn off" never waits: PR #595).
const AT_ONCE: Duration = Duration::from_secs(2);

const PROMPT_A: &str = "agent-prompt-of-a.";
const PROMPT_B: &str = "agent-prompt-of-b.";
const FIRST: &str = "Run the tests, then ask b for a review.";
const REVIEW: &str = "b, please review the change.";
const SECOND: &str = "A second note from the phone.";
const THIRD: &str = "A third note from the phone.";
const REVIEWED: &str = "The change looks right.";
/// The longest wait for the client to see a lost connection: the idle
/// limit of QUIC (`wire::IDLE_END`, 20 s), plus up to one keep-alive
/// (`wire::KEEP_ALIVE`, 5 s; the idle timer starts again at the first
/// keep-alive after the last packet that came), plus 35 s for a slow CI
/// runner. The loss comes 20 to 25 s after the cut.
const LOST: Duration = Duration::from_secs(60);
/// The text of a failed bind of `[::1]` (issue #639).
const NEEDS_IPV6: &str = "this test needs the IPv6 loopback address [::1] (issue #639): the cut of step 7 must be the only route of its phone";
/// The longest wait for the client to come back after the cut is mended.
/// At worst a dial through the closed cut runs to its end
/// (`wire::DIAL_WITH_LOOKUP`, 20 s), then the client waits
/// (`retry_wait(1)`, 2 s) and dials again; plus 38 s for a slow CI runner.
const BACK: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// The hook of the bridge
// ---------------------------------------------------------------------------

/// A hook that holds one step of one command while it is armed, and counts
/// each body that starts (a change runs once: design 6.4).
struct Gate {
    target: Mutex<Option<(Step, &'static str)>>,
    permits: Semaphore,
    waiting: AtomicUsize,
    bodies: Mutex<BTreeMap<String, usize>>,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            target: Mutex::new(None),
            permits: Semaphore::new(0),
            waiting: AtomicUsize::new(0),
            bodies: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Gate {
    fn hook(self: &Arc<Self>) -> Hook {
        let gate = Arc::clone(self);
        Arc::new(move |step, name| {
            let gate = Arc::clone(&gate);
            if step == Step::BeforeBody {
                *gate
                    .bodies
                    .lock()
                    .unwrap()
                    .entry(name.to_owned())
                    .or_default() += 1;
            }
            let hit = gate
                .target
                .lock()
                .unwrap()
                .is_some_and(|(at, command)| at == step && command == name);
            Box::pin(async move {
                if hit {
                    gate.waiting.fetch_add(1, Ordering::SeqCst);
                    gate.permits.acquire().await.unwrap().forget();
                }
            })
        })
    }

    /// Holds the next `step` of `command`.
    fn arm(&self, step: Step, command: &'static str) {
        self.waiting.store(0, Ordering::SeqCst);
        *self.target.lock().unwrap() = Some((step, command));
    }

    /// Waits until a call holds at the armed step, then holds no new call.
    async fn held(&self) {
        until("a call holds at the hook", || {
            self.waiting.load(Ordering::SeqCst) == 1
        })
        .await;
        *self.target.lock().unwrap() = None;
    }

    fn release(&self) {
        self.permits.add_permits(1);
    }

    /// The count of bodies of `command` that started.
    fn bodies(&self, command: &str) -> usize {
        self.bodies
            .lock()
            .unwrap()
            .get(command)
            .copied()
            .unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------
// The cut
// ---------------------------------------------------------------------------

/// A UDP relay of the test between one phone and the computer. While it is
/// cut, it drops each packet in both directions: the connection is lost with
/// no close, as on a network that goes away.
///
/// The cut must be the only route (issue #639). The computer gives the phone
/// its own address (127.0.0.1 and its port) as a candidate of the NAT
/// traversal of `iroh`, and `iroh` can open a second path to it on the same
/// connection, also after the cut. The connection then moves to that path
/// and never ends at its idle limit. So the phone side of the relay is on
/// `[::1]`, and the phone of the cut binds only `[::1]` (`pair_at`): it
/// cannot send to an IPv4 address, so the cut is its only route. The
/// computer side stays on 127.0.0.1.
struct Cut {
    addr: SocketAddr,
    open: Arc<AtomicBool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Cut {
    async fn start(computer: SocketAddr) -> Self {
        let front = Arc::new(
            tokio::net::UdpSocket::bind((Ipv6Addr::LOCALHOST, 0))
                .await
                .expect(NEEDS_IPV6),
        );
        let back = Arc::new(
            tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap(),
        );
        let addr = front.local_addr().unwrap();
        let open = Arc::new(AtomicBool::new(true));
        let phone: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        // A receive error goes on to the next datagram: on Windows a UDP
        // socket reports an ICMP "port unreachable" of an earlier send as
        // an error of the next receive (while the computer restarts).
        let up = {
            let (front, back, open, phone) =
                (front.clone(), back.clone(), open.clone(), phone.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    let Ok((len, from)) = front.recv_from(&mut buf).await else {
                        tokio::task::yield_now().await;
                        continue;
                    };
                    *phone.lock().unwrap() = Some(from);
                    if open.load(Ordering::SeqCst) {
                        let _ = back.send_to(&buf[..len], computer).await;
                    }
                }
            })
        };
        let down = {
            let open = open.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    let Ok((len, _)) = back.recv_from(&mut buf).await else {
                        tokio::task::yield_now().await;
                        continue;
                    };
                    let to = *phone.lock().unwrap();
                    if let Some(to) = to.filter(|_| open.load(Ordering::SeqCst)) {
                        let _ = front.send_to(&buf[..len], to).await;
                    }
                }
            })
        };
        Self {
            addr,
            open,
            tasks: vec![up, down],
        }
    }

    fn cut(&self) {
        self.open.store(false, Ordering::SeqCst);
    }

    fn mend(&self) {
        self.open.store(true, Ordering::SeqCst);
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

// ---------------------------------------------------------------------------
// The computer
// ---------------------------------------------------------------------------

/// The core, the remote service and the stores of one scenario. The home
/// folder of the core is a temporary folder (`HOME` of its environment),
/// so `list_folders` reads no folder of the user.
///
/// Each connection comes from 127.0.0.1 with no relay, so the filter of the
/// endpoint counts it as a try of a stranger until the key check; the key
/// check of a paired phone gives the try back (design 8.5, issue #628).
struct Scene {
    _dir: tempfile::TempDir,
    data: PathBuf,
    home: PathBuf,
    core: Arc<Core>,
    fake: FakeControl,
    service: Arc<RemoteService>,
    hold: UpdateHold,
    key_store: Arc<MemoryStore>,
    os: Arc<ScriptedOs>,
    gate: Arc<Gate>,
    lanes: Option<LaneLimits>,
    /// The port of the endpoint on 127.0.0.1. The phone knows the address
    /// of the computer only from its plan (no lookup), so each start of the
    /// endpoint (Turn on, a restart) binds the same port. Before such a
    /// start the scene waits until the port is free ([`port_frees`], issue
    /// #667).
    port: Arc<AtomicU16>,
    /// The guard of the ports of this program, taken before the first bind.
    /// A scene that starts its endpoint again takes [`Ports::alone`], so no
    /// other test takes its port while it is free.
    _ports: Ports,
}

impl Scene {
    async fn start(lanes: Option<LaneLimits>, ports: Ports) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        fake.bus(Arc::new(common::HttpFakeBus::default()) as Arc<dyn FakeBus>);
        let window = Arc::new(RecordingSink::new());
        let env = BTreeMap::from([(OsString::from("HOME"), home.clone().into_os_string())]);
        let config = CoreConfig::new(
            "test",
            "0",
            &data,
            vec![provider as Arc<dyn DriverFactory>],
            window as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(env, &[ProviderId::from(PROVIDER)]),
        );
        let core = Arc::new(Core::start_with(config).await.unwrap());
        fake.hold_core_token(core.weak_token());
        let key_store = Arc::new(MemoryStore::new());
        let os = Arc::new(ScriptedOs::new());
        let hold = UpdateHold::default();
        let gate = Arc::new(Gate::default());
        let port = Arc::new(AtomicU16::new(0));
        let service =
            Self::service(&core, &data, &key_store, &os, &hold, &gate, lanes, &port).await;
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        assert_eq!(service.state(), RemoteState::On);
        let scene = Self {
            _dir: dir,
            data,
            home,
            core,
            fake,
            service,
            hold,
            key_store,
            os,
            gate,
            lanes,
            port,
            _ports: ports,
        };
        scene.port.store(scene.addr().port(), Ordering::SeqCst);
        scene
    }

    #[allow(clippy::too_many_arguments, reason = "The parts of one start.")]
    async fn service(
        core: &Arc<Core>,
        data: &Path,
        key_store: &Arc<MemoryStore>,
        os: &Arc<ScriptedOs>,
        hold: &UpdateHold,
        gate: &Arc<Gate>,
        lanes: Option<LaneLimits>,
        port: &Arc<AtomicU16>,
    ) -> Arc<RemoteService> {
        let settings = settings_with(data, key_store.clone()).await;
        let mut bridge = BridgeParts::new(core, hold.clone()).with_hook(gate.hook());
        if let Some(lanes) = lanes {
            bridge = bridge.with_lanes(lanes);
        }
        let port = Arc::clone(port);
        let net = NetConfig::custom(Arc::new(move |_: Option<&iroh::RelayUrl>| {
            Endpoint::builder(presets::Minimal)
                .clear_address_lookup()
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr(SocketAddr::from((
                    [127, 0, 0, 1],
                    port.load(Ordering::SeqCst),
                )))
                .unwrap()
        }));
        RemoteService::start_with_bridge(
            Parts {
                events: Arc::clone(core.events()),
                net,
                limits: Limits {
                    handshake: Duration::from_secs(2),
                    code_life: Duration::from_secs(30),
                    unconfirmed_life: Duration::from_secs(60),
                    hello: Duration::from_secs(5),
                },
                app_version: APP.to_owned(),
                computer_name: "Desk".to_owned(),
                os: Some(os.clone()),
                system_warning: None,
            },
            settings,
            bridge,
        )
    }

    /// A restart of the app on the same files: a new service with a new
    /// boot ID. The core stays.
    async fn restart(&mut self) {
        assert!(stop_service(&self.service).await);
        let old_boot = self.service.boot_id().to_owned();
        // The new service binds the same port (issue #667).
        self.port_frees().await;
        self.service = Self::service(
            &self.core,
            &self.data,
            &self.key_store,
            &self.os,
            &self.hold,
            &self.gate,
            self.lanes,
            &self.port,
        )
        .await;
        assert_eq!(self.service.settled(WAIT).await, RemoteState::On);
        assert_ne!(self.service.boot_id(), old_boot);
    }

    /// Waits until the port of the endpoint is free after its close.
    async fn port_frees(&self) {
        port_frees(SocketAddr::from((
            [127, 0, 0, 1],
            self.port.load(Ordering::SeqCst),
        )))
        .await;
    }

    fn addr(&self) -> SocketAddr {
        self.service
            .endpoint_addr()
            .unwrap()
            .ip_addrs()
            .copied()
            .find(SocketAddr::is_ipv4)
            .unwrap()
    }

    /// The phone app pairs with this computer: the QR text of the window,
    /// the real client, and "Allow" at the computer.
    async fn pair(&self, name: &str) -> PhoneApp {
        self.pair_at(name, self.addr()).await
    }

    /// Pairs a phone that knows the computer at `computer`: the computer
    /// itself, or a [`Cut`] in front of it.
    async fn pair_at(&self, name: &str, computer: SocketAddr) -> PhoneApp {
        let store = MemoryStore::new();
        let (key, _) = identity::load_or_make_device_key(&store).unwrap();
        let public = *SecretKey::from_bytes(key.secret_bytes())
            .public()
            .as_bytes();
        let mut plan = EndpointPlan::loopback(computer);
        if computer.is_ipv6() {
            // The phone of a cut (issue #639): only `[::1]`, so that the cut
            // is its only route to the computer.
            plan.bind_addr = Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 0)));
        }
        let net = Arc::new(
            IrohNetwork::bind(&key, plan, Arc::new(|| true))
                .await
                .unwrap_or_else(|error| {
                    if computer.is_ipv6() {
                        panic!("{NEEDS_IPV6}: {error}")
                    }
                    panic!("the phone endpoint did not bind: {error}")
                }),
        );
        let list_dir = tempfile::tempdir().unwrap();
        let list = PairedList::in_dir(list_dir.path());
        let text = self
            .service
            .begin_pairing()
            .await
            .unwrap()
            .pairing
            .unwrap()
            .text;
        let challenged = guard(
            "the pairing",
            begin_pairing(&*net, &SystemClock, &list, &text, name, APP),
        )
        .await
        .unwrap();
        assert_eq!(challenged.digits().len(), 6);
        let entry = guard(
            "Allow at the computer",
            challenged.finish(&list, &SystemClock),
        )
        .await
        .unwrap();
        assert!(
            self.os.calls().iter().any(
                |call| matches!(call, OsCall::AskPairing { phone_name, .. } if phone_name == name)
            ),
            "the computer asked about {name}"
        );
        let (link, events) = Link::start(
            LinkConfig::for_entry(&entry, APP).unwrap(),
            net.clone(),
            Arc::new(SystemClock),
        );
        let mut phone = PhoneApp {
            name: name.to_owned(),
            public,
            net,
            _list_dir: list_dir,
            link: Arc::new(link),
            events,
            last_seq: 0,
        };
        assert!(!phone.welcome().await, "a first connection");
        phone
    }

    /// A phone is in the list of the phones of the computer.
    fn has_phone(&self, name: &str) -> bool {
        self.service
            .view()
            .phones
            .iter()
            .any(|phone| phone.name == name)
    }

    /// A raw connection of a third paired phone, "Probe": it sends frames
    /// that the client never sends.
    async fn probe(&self) -> (Endpoint, PhoneLink) {
        let secret = SecretKey::from_bytes(
            identity::load_or_make_device_key(&MemoryStore::new())
                .unwrap()
                .0
                .secret_bytes(),
        );
        self.service
            .add_phone_for_test(secret.public().as_bytes(), "Probe")
            .await
            .unwrap();
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
            .unwrap()
            .secret_key(secret)
            .bind()
            .await
            .unwrap();
        let link = test_phone::connect(&endpoint, self.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .unwrap();
        (endpoint, link)
    }

    /// Holds the lock of the changes with a "Reset" whose question waits,
    /// as an open panel of the OS does. Release it with
    /// `os.release(Answer::DoNotAllow)`.
    async fn hold_the_lock(&self) -> tokio::task::JoinHandle<()> {
        let asked = self.os_calls(&OsCall::AskReset);
        self.os.hold_reset();
        let service = Arc::clone(&self.service);
        let reset = tokio::spawn(async move {
            let _ = service.change(RemoteAccessChange::Reset).await;
        });
        until("the question of Reset is open", || {
            self.os_calls(&OsCall::AskReset) > asked
        })
        .await;
        reset
    }

    /// The count of the questions `call` of the OS so far.
    fn os_calls(&self, call: &OsCall) -> usize {
        self.os.calls().iter().filter(|seen| *seen == call).count()
    }

    /// Stops the service, then the core. Each task of the bridge ends, and
    /// the fake saw no break of the driver contract.
    async fn stop(self) {
        assert!(stop_service(&self.service).await);
        assert_eq!(
            self.service.bridge_tasks(),
            0,
            "a task of the bridge is left"
        );
        until("each lane goes", || self.service.open_lanes() == 0).await;
        tokio::time::timeout(CORE_SHUTDOWN_LIMIT, self.core.shutdown())
            .await
            .expect("the shutdown returns in its limit");
        assert_eq!(self.fake.violations(), Vec::<String>::new());
    }
}

// ---------------------------------------------------------------------------
// The phone
// ---------------------------------------------------------------------------

/// One phone app: its device key, its network, its list and its link.
struct PhoneApp {
    name: String,
    public: [u8; 32],
    net: Arc<IrohNetwork>,
    _list_dir: tempfile::TempDir,
    link: Arc<Link>,
    events: mpsc::Receiver<LinkEvent>,
    /// The `seq` of the last push of this boot: it only grows, also across
    /// connections (design 6.3).
    last_seq: u64,
}

impl PhoneApp {
    /// The next event of the link. A push gets its `Ack`, and its `seq` must
    /// be larger than each earlier `seq` of the same boot.
    async fn next(&mut self) -> LinkEvent {
        let event = guard("an event of the link", self.events.recv())
            .await
            .unwrap_or_else(|| panic!("the link of {} ended", self.name));
        match &event {
            LinkEvent::Push(push) => {
                let seq = match push {
                    Push::Event { seq, .. } | Push::Notice { seq, .. } => *seq,
                };
                assert!(
                    seq > self.last_seq,
                    "{}: seq {seq} after {} (design 6.3)",
                    self.name,
                    self.last_seq
                );
                self.last_seq = seq;
                self.link.ack(seq).await;
            }
            LinkEvent::Welcome {
                restarted: true, ..
            } => self.last_seq = 0,
            _ => {}
        }
        event
    }

    /// Waits for the next Welcome: `true` when the app on the computer
    /// restarted (a new boot ID).
    async fn welcome(&mut self) -> bool {
        loop {
            if let LinkEvent::Welcome { restarted, .. } = self.next().await {
                return restarted;
            }
        }
    }

    /// Waits for the next event `name`, and gives its payload.
    async fn event(&mut self, name: &str) -> Value {
        loop {
            if let LinkEvent::Push(Push::Event {
                name: got, payload, ..
            }) = self.next().await
                && got == name
            {
                return payload;
            }
        }
    }

    /// Waits for the next notice `kind`, and gives its `memberName`.
    async fn notice(&mut self, kind: &str) -> Option<String> {
        loop {
            if let LinkEvent::Push(Push::Notice {
                kind: got,
                member_name,
                ..
            }) = self.next().await
                && got == kind
            {
                return member_name;
            }
        }
    }

    /// Waits until the state of the link passes `check`.
    async fn until_state(&self, what: &str, check: impl Fn(&LinkState) -> bool) -> LinkState {
        self.until_state_within(WAIT, what, check).await
    }

    async fn until_state_within(
        &self,
        limit: Duration,
        what: &str,
        check: impl Fn(&LinkState) -> bool,
    ) -> LinkState {
        let mut state = self.link.state();
        tokio::time::timeout(limit, async {
            loop {
                let now = state.borrow_and_update().clone();
                if check(&now) {
                    return now;
                }
                state.changed().await.unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the step did not come in {limit:?}: {what}"))
    }

    /// A poke, and the end of the try that it starts: the state after it.
    /// The watch is taken before the poke, so the old state does not count
    /// (review of PR #621, P1-1).
    async fn try_after_poke(&self, what: &str) -> LinkState {
        let mut watch = self.link.state();
        let _ = watch.borrow_and_update();
        self.link.poke();
        guard("the new try starts", watch.changed()).await.unwrap();
        self.until_state(what, |state| !matches!(state, LinkState::Connecting))
            .await
    }

    /// A call of the phone app, as the UI makes it.
    async fn call(&self, command: &str, args: Value) -> Result<Value, CallError> {
        let request = CallRequest::new(command, args).unwrap();
        guard(command, self.link.call(request)).await
    }

    /// A call in its own task, so that the test can break its connection.
    fn spawn_call(
        &self,
        command: &str,
        args: Value,
    ) -> tokio::task::JoinHandle<Result<Value, CallError>> {
        let request = CallRequest::new(command, args).unwrap();
        let link = Arc::clone(&self.link);
        tokio::spawn(async move { link.call(request).await })
    }

    /// A call that the user confirmed on the phone (design 16.1).
    async fn confirmed(&self, command: &str, args: Value) -> Result<Value, CallError> {
        let request = CallRequest::new(command, args).unwrap();
        assert!(request.needs_proof(), "{command} asks for no proof");
        guard(command, self.link.call(request.confirmed_by_user())).await
    }

    async fn stop(self) {
        guard("the stop of the link", self.link.stop()).await;
        assert_eq!(self.link.live_tasks(), 0);
        guard("the phone endpoint", self.net.close()).await;
    }
}

/// `true` for a state with a connection.
fn connected(state: &LinkState) -> bool {
    matches!(state, LinkState::Connected { .. })
}

/// One call on its own stream of a raw connection.
async fn raw_call(link: &PhoneLink, call: &Call) -> Result<Reply, FrameError> {
    let (mut send, mut recv) = link.connection.open_bi().await.unwrap();
    wire::write_frame(&mut send, call, CALL_FRAME_MAX)
        .await
        .unwrap();
    send.finish().unwrap();
    guard("a raw call", wire::read_frame(&mut recv, REPLY_FRAME_MAX)).await
}

fn refusal(reply: Result<Reply, FrameError>) -> (String, String) {
    match reply {
        Ok(Reply::Failed { kind, message }) => (kind, message),
        other => panic!("not refused: {other:?}"),
    }
}

/// The body of a message of a `message://appended` payload.
fn body_of(payload: &Value) -> String {
    payload
        .get("body")
        .or_else(|| payload.pointer("/message/body"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn args<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap()
}

fn draft(to: &str, body: &str) -> MessageDraft {
    MessageDraft {
        to: vec![to.to_owned()],
        body: body.to_owned(),
        kind: None,
        reply_to: None,
        urgent: false,
    }
}

fn post(room: &RoomId, to: &str, body: &str) -> Value {
    json!({ "roomId": room.as_str(), "draft": args(&draft(to, body)) })
}

/// Each message of the room, as the phone reads it.
async fn messages(phone: &PhoneApp, room: &RoomId) -> Vec<Value> {
    let value = phone
        .call(
            "read_messages",
            json!({ "roomId": room.as_str(), "limit": 500 }),
        )
        .await
        .unwrap();
    value.as_array().cloned().unwrap()
}

async fn count(phone: &PhoneApp, room: &RoomId, body: &str) -> usize {
    messages(phone, room)
        .await
        .iter()
        .filter(|message| message["body"] == body)
        .count()
}

/// The state of the member `name`, as the phone reads it.
async fn member_state(phone: &PhoneApp, room: &RoomId, name: &str) -> Value {
    let snapshot = phone
        .call("get_room", json!({ "roomId": room.as_str() }))
        .await
        .unwrap();
    snapshot["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["name"] == name)
        .unwrap()["state"]
        .clone()
}

async fn wait_member(phone: &PhoneApp, room: &RoomId, name: &str, state: MemberState) {
    let want = args(&state);
    guard("the state of a member", async {
        while member_state(phone, room, name).await != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

fn shell_ask(id: &str, line: &str) -> FakeStep {
    FakeStep::PermissionRequest {
        id: PermissionId::from(id),
        tool: "Bash".to_owned(),
        input: json!({ "command": line }),
        key: json!({ "command": line, "tool": "Bash" }).to_string(),
        note: None,
        shell: Some(ShellRequest {
            line: Some(line.to_owned()),
            unsandboxed: false,
        }),
    }
}

fn scripts(fake: &FakeControl) {
    fake.script_for_text(
        PROMPT_A,
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                shell_ask("p1", "cargo test --quiet"),
                // The wide rule of p1 allows p2 with no tray row.
                shell_ask("p2", "cargo test --release"),
                FakeStep::Send {
                    to: vec!["b".to_owned()],
                    body: REVIEW.to_owned(),
                    kind: None,
                },
                FakeStep::Text("done".into()),
            ])],
            ..FakeScript::default()
        },
    );
    fake.script_for_text(
        PROMPT_B,
        FakeScript {
            turns: vec![FakeTurn::new(vec![
                FakeStep::Send {
                    to: vec!["human".to_owned()],
                    body: REVIEWED.to_owned(),
                    kind: None,
                },
                FakeStep::Text("reviewed".into()),
            ])],
            ..FakeScript::default()
        },
    );
}

/// The room of the wizard: two agents on Ask and the moderator.
fn new_room(name: &str, folder: &str) -> NewRoom {
    let agent = |name: &str, prompt: &str| NewAgent {
        about: String::new(),
        name: name.to_owned(),
        role: "implementer".to_owned(),
        provider: ProviderId::from(PROVIDER),
        model: None,
        effort: None,
        prompt: prompt.to_owned(),
        is_moderator: false,
        worktree: false,
        permission_preset: PermissionPreset::Ask,
        context_policy: None,
        compact_threshold: None,
    };
    NewRoom {
        full_auto: false,
        name: name.to_owned(),
        brief: String::new(),
        repo_path: folder.to_owned(),
        agents: vec![agent("a", PROMPT_A), agent("b", PROMPT_B)],
        base_branch: None,
        settings: RoomSettings::default(),
        moderator: Some(NewModerator {
            name: "lead".to_owned(),
            settings: ModeratorSettings {
                about: String::new(),
                provider: ProviderId::from(PROVIDER),
                model: None,
                effort: None,
                prompt: String::new(),
                context_policy: None,
                compact_threshold: None,
            },
        }),
    }
}

/// The page of `path` (or the roots), through the bridge.
async fn folders(phone: &PhoneApp, path: Option<&str>) -> Result<Value, CallError> {
    let query = FolderQuery {
        path: path.map(str::to_owned),
    };
    phone
        .call("list_folders", json!({ "query": args(&query) }))
        .await
}

/// The path of the folder `name` of a page.
fn folder_in(page: &Value, name: &str) -> String {
    page["folders"]
        .as_array()
        .unwrap()
        .iter()
        .find(|folder| folder["name"] == name)
        .unwrap_or_else(|| panic!("no folder {name} in {page}"))["path"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn names_in(page: &Value) -> Vec<String> {
    page["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["name"].as_str().unwrap().to_owned())
        .collect()
}

// ---------------------------------------------------------------------------
// The scenario
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_scenario_the_whole_path_of_a_phone() {
    let mut scene = Scene::start(None, Ports::alone().await).await;
    scripts(&scene.fake);
    let project = scene.home.join("projects").join("billing");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::create_dir_all(project.join(".secret")).unwrap();

    // Step 1: the phone app pairs with the real client (design 8.1). Its
    // first connection confirms the entry at the computer.
    // The first phone reaches the computer through a cut that the test can
    // open and close (step 7).
    let cut = Cut::start(scene.addr()).await;
    let mut a = scene.pair_at("Pixel", cut.addr).await;
    assert!(scene.has_phone("Pixel"));

    // Step 2: the New room wizard on the phone (design 15, #608): the reads
    // of the wizard, then the folder browser from the roots to the folder.
    for (command, call_args) in [
        ("list_providers", json!({ "refresh": false })),
        ("list_templates", json!({})),
        ("get_agent_defaults", json!({})),
    ] {
        a.call(command, call_args).await.unwrap();
    }
    let roots = folders(&a, None).await.unwrap();
    let home = folder_in(&roots, ai_chatrooms::commands::HOME_NAME);
    let projects = folder_in(&folders(&a, Some(&home)).await.unwrap(), "projects");
    let billing = folder_in(&folders(&a, Some(&projects)).await.unwrap(), "billing");
    let page = folders(&a, Some(&billing)).await.unwrap();
    // A hidden folder is not on the page (#608).
    assert_eq!(names_in(&page), ["src"], "{page}");
    // A path outside of the roots is refused, also when it exists (#608).
    let outside = scene.data.to_string_lossy().into_owned();
    assert_eq!(
        folders(&a, Some(&outside)).await.unwrap_err(),
        CallError::Failed {
            kind: "invalid".to_owned(),
            message: OUTSIDE_ROOTS.to_owned(),
        }
    );
    a.call("get_repo_trust", json!({ "path": billing }))
        .await
        .unwrap();
    let snapshot = a
        .call(
            "create_room",
            json!({ "spec": args(&new_room("billing", &billing)) }),
        )
        .await
        .unwrap();
    let room = RoomId::from(snapshot["room"]["id"].as_str().unwrap());
    let member_id = |name: &str| {
        MemberId::from(
            snapshot["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|member| member["name"] == name)
                .unwrap()["id"]
                .as_str()
                .unwrap(),
        )
    };
    // The moderator decides nothing: the message of step 3 waits for the
    // human (step 5).
    scene
        .fake
        .set_decision(&member_id("lead"), FakeDecision::Nothing);
    wait_member(&a, &room, "a", MemberState::Idle).await;

    // Step 3: a message, and an approval with a wide rule by its ID.
    a.call("post_message", post(&room, "a", FIRST))
        .await
        .unwrap();
    loop {
        if body_of(&a.event(MESSAGE_APPENDED).await) == FIRST {
            break;
        }
    }
    wait_member(&a, &room, "a", MemberState::NeedsApproval).await;
    let approvals = a.call("list_approvals", json!({})).await.unwrap();
    let approval = approvals
        .as_array()
        .unwrap()
        .iter()
        .find(|approval| approval["state"] == "open")
        .unwrap()
        .clone();
    // The widest prefix rule that the core offers: the fewest words.
    let choice = approval["choices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|choice| choice["kind"] != "exact")
        .min_by_key(|choice| choice["starts"][0].as_array().map_or(usize::MAX, Vec::len))
        .unwrap_or_else(|| panic!("no prefix rule in {approval}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let answer = json!({
        "approvalId": approval["id"],
        "answer": args(&ApprovalAnswer::AlwaysAllow { choice }),
    });
    // "Always allow" needs the proof of the user (design 16.1).
    assert_eq!(
        a.call("answer_approval", answer.clone()).await.unwrap_err(),
        CallError::NeedsProof
    );
    a.confirmed("answer_approval", answer).await.unwrap();
    // p2 runs on the rule, and the message to b waits at the gate.
    let review = guard("the message to b waits for the human", async {
        loop {
            if let Some(message) = messages(&a, &room).await.into_iter().find(|message| {
                message["body"] == REVIEW && message["routingState"] == "needs_human"
            }) {
                return message;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    wait_member(&a, &room, "a", MemberState::Idle).await;
    let open = a.call("list_approvals", json!({})).await.unwrap();
    assert!(
        !open
            .as_array()
            .unwrap()
            .iter()
            .any(|approval| approval["state"] == "open"),
        "the rule allowed p2 with no tray row: {open}"
    );

    // Step 4: the switch of #500. On asks for the proof; off does not.
    let on = json!({ "roomId": room.as_str(), "on": true, "expected": false });
    assert_eq!(
        a.call("set_room_full_auto", on.clone()).await.unwrap_err(),
        CallError::NeedsProof
    );
    let summary = a.confirmed("set_room_full_auto", on).await.unwrap();
    assert_eq!(summary["fullAuto"], true, "{summary}");
    let summary = a
        .call(
            "set_room_full_auto",
            json!({ "roomId": room.as_str(), "on": false, "expected": true }),
        )
        .await
        .unwrap();
    assert_eq!(summary["fullAuto"], false, "{summary}");

    // Step 5: the human decides the message on the phone; b gets it.
    a.call(
        "decide_message",
        json!({
            "roomId": room.as_str(),
            "seq": review["seq"],
            "decision": args(&DecisionDraft::Allow),
        }),
    )
    .await
    .unwrap();
    guard("b gets the message", async {
        while !scene
            .fake
            .calls(&member_id("b"))
            .iter()
            .any(|call| matches!(call, ai_chatrooms::drivers::fake::FakeCall::Prompt(text) if text.contains(REVIEW)))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    // b was idle before the decision, so its state alone proves nothing:
    // its message to the human comes from the turn, then the turn ends.
    loop {
        if body_of(&a.event(MESSAGE_APPENDED).await) == REVIEWED {
            break;
        }
    }
    wait_member(&a, &room, "b", MemberState::Idle).await;

    // Step 6: a second phone. The first one hears of it (design 9.7), and
    // it sees a setting that the first one changes (design 11.1).
    let mut b = scene.pair("Tablet").await;
    assert_eq!(a.notice(NEW_PHONE_NOTICE).await.as_deref(), Some("Tablet"));
    let mut defaults = a.call("get_room_defaults", json!({})).await.unwrap();
    defaults["depthCap"] = json!(defaults["depthCap"].as_u64().unwrap_or(5) + 3);
    a.call("set_room_defaults", json!({ "settings": defaults }))
        .await
        .unwrap();
    assert_eq!(b.event(DATA_CHANGED).await["part"], "room_defaults");
    assert_eq!(
        b.call("get_room_defaults", json!({})).await.unwrap(),
        defaults
    );

    // Step 7: the connection of the first phone is lost in a change, while
    // remote access stays on (design 6.4). No packet passes the cut, so the
    // connection ends at its idle limit with no close, 20 to 25 s later. The client tries
    // again by itself, with no poke, and the same life of the endpoint
    // serves the change again: it gets its kept answer from the ledger and
    // runs once.
    scene.gate.arm(Step::AfterBody, "post_message");
    let second = a.spawn_call("post_message", post(&room, "a", SECOND));
    scene.gate.held().await;
    let ran = scene.gate.bodies("post_message");
    cut.cut();
    // The first state that is not connected: `Retrying` lasts only the
    // first wait of 1 s, so a test that comes late sees `Connecting`. Both
    // show that the client saw the loss.
    a.until_state_within(LOST, "the client sees the lost connection", |state| {
        !connected(state)
    })
    .await;
    // The body ends while the phone is away: its answer goes only into the
    // ledger.
    scene.gate.release();
    cut.mend();
    a.until_state_within(BACK, "the client comes back by itself", connected)
        .await;
    assert!(!a.welcome().await, "the same boot");
    let answer = guard("the answer of the change", second).await.unwrap();
    // The count of bodies is the check of "once": a second run of the same
    // post would also get the refusal of a duplicate post of the hub
    // (PRD 7.5), so the count of messages alone cannot show it.
    assert_eq!(
        scene.gate.bodies("post_message"),
        ran,
        "the change ran once"
    );
    answer.unwrap();
    assert_eq!(count(&a, &room, SECOND).await, 1);

    // Step 8: "Turn off" in the middle of a change takes effect at once and
    // never waits (PR #595). A "Turn on" that a "Turn off" overtakes
    // answers `conflict`. After "Turn off" the client is refused; after
    // "Turn on" it connects again with the same pairing, and the open
    // change gets its kept answer (the same boot: "Turn off" keeps the
    // ledger). The `seq` of the events grows over each reconnect: `next`
    // checks it on each push.
    let before = a.last_seq;
    scene.gate.arm(Step::AfterBody, "mark_room_read");
    let mark = a.spawn_call(
        "mark_room_read",
        json!({ "roomId": room.as_str(), "seq": 1 }),
    );
    scene.gate.held().await;
    let marks = scene.gate.bodies("mark_room_read");
    tokio::time::timeout(AT_ONCE, scene.service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the change")
        .unwrap();
    assert_eq!(scene.service.state(), RemoteState::Off);
    assert!(!scene.service.has_endpoint());
    for phone in [&a, &b] {
        phone
            .until_state("the phone hears that remote access is off", |state| {
                matches!(
                    state,
                    LinkState::Stopped {
                        reason: Reason::RemoteOff
                    }
                )
            })
            .await;
    }
    // The client is refused: no connection, and a new action fails at once.
    assert_eq!(
        a.call("list_rooms", json!({})).await.unwrap_err(),
        CallError::NotConnected
    );
    // A "Turn on" that a "Turn off" overtakes.
    let asked = scene.os_calls(&OsCall::AskTurnOn);
    scene.os.hold_turn_on();
    let turn_on = {
        let service = Arc::clone(&scene.service);
        tokio::spawn(async move { service.change(RemoteAccessChange::TurnOn).await })
    };
    until("the question of Turn on is open", || {
        scene.os_calls(&OsCall::AskTurnOn) > asked
    })
    .await;
    tokio::time::timeout(AT_ONCE, scene.service.change(RemoteAccessChange::TurnOff))
        .await
        .expect("Turn off waited for the question")
        .unwrap();
    scene.os.release(Answer::Allow);
    let error = guard("the overtaken Turn on", turn_on)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind, ai_chatrooms::error::ErrorKind::Conflict);
    assert_eq!(scene.service.state(), RemoteState::Off);
    // The next Turn on binds the same port again (issue #667).
    scene.port_frees().await;
    // The held change ends while remote access is off.
    scene.gate.release();
    scene
        .service
        .change(RemoteAccessChange::TurnOn)
        .await
        .unwrap();
    assert_eq!(scene.service.state(), RemoteState::On);
    a.link.poke();
    assert!(!a.welcome().await, "the same boot after Turn on");
    let answer = guard("the answer of mark_room_read", mark).await.unwrap();
    assert_eq!(
        scene.gate.bodies("mark_room_read"),
        marks,
        "the change ran once"
    );
    answer.unwrap();
    b.link.poke();
    assert!(!b.welcome().await);
    post_message_with(&scene.core, room.clone(), draft("a", "w1"))
        .await
        .unwrap();
    loop {
        if body_of(&a.event(MESSAGE_APPENDED).await) == "w1" {
            break;
        }
    }
    assert!(a.last_seq > before);

    // Step 9: the computer refuses by itself what the client refuses
    // first: a raw connection of a third paired phone sends each command
    // that is not on the phone list (each one is refused by name, before
    // its arguments are read: design 5.1, 6.1 step 2), and the switch of
    // #500 with no confirmation (design 16.1).
    let (probe_endpoint, probe) = scene.probe().await;
    let desktop_only: Vec<&str> = COMMAND_NAMES
        .iter()
        .copied()
        .filter(|name| !surface::phone_may_call(name))
        .collect();
    assert!(!desktop_only.is_empty());
    for name in &desktop_only {
        let call = Call {
            command: (*name).to_owned(),
            args: json!({}),
            request_id: Some(wire::new_request_id().unwrap()),
            confirmation: None,
        };
        assert_eq!(
            refusal(raw_call(&probe, &call).await),
            ("invalid".to_owned(), wire::DESKTOP_ONLY.to_owned()),
            "{name}"
        );
    }
    let call = Call {
        command: "set_room_full_auto".to_owned(),
        args: json!({ "roomId": room.as_str(), "on": true, "expected": false }),
        request_id: Some(wire::new_request_id().unwrap()),
        confirmation: None,
    };
    assert_eq!(
        refusal(raw_call(&probe, &call).await),
        ("invalid".to_owned(), bridge::NEEDS_PROOF.to_owned())
    );
    let summary = a
        .call("get_room", json!({ "roomId": room.as_str() }))
        .await
        .unwrap();
    assert_eq!(summary["room"]["fullAuto"], false, "{summary}");
    probe.connection.close(0u32.into(), b"");
    probe_endpoint.close().await;

    // Step 10: a restart of the app with a change whose answer is lost. The
    // new boot ID ends the change: `OutcomeUnknown`, and no second run
    // (design 6.4).
    scene.gate.arm(Step::AfterBody, "post_message");
    let third = a.spawn_call("post_message", post(&room, "a", THIRD));
    scene.gate.held().await;
    let ran = scene.gate.bodies("post_message");
    scene.restart().await;
    a.link.poke();
    assert!(a.welcome().await, "a new boot ID");
    assert_eq!(
        guard("the end of the change", third).await.unwrap(),
        Err(CallError::OutcomeUnknown)
    );
    // The phone sent nothing again: no new body (the count of messages
    // alone cannot show it, see step 7).
    assert_eq!(scene.gate.bodies("post_message"), ran, "no second run");
    assert_eq!(count(&a, &room, THIRD).await, 1);
    b.link.poke();
    assert!(b.welcome().await);

    // Step 11: a removal of the second phone that passes its limit of 5 s
    // (a panel of the OS holds the lock) gives `removal_pending` at once
    // and its result later (design 6.3).
    let reset = scene.hold_the_lock().await;
    let short = short_key(&b.public);
    let id = wire::new_request_id().unwrap();
    a.link
        .remove_phone(&short, Confirmation::for_remove_phone(&id, &short))
        .await
        .unwrap();
    assert_eq!(a.notice(REMOVAL_PENDING_NOTICE).await, None);
    assert!(scene.has_phone("Tablet"));
    scene.os.release(Answer::DoNotAllow);
    guard("the reset", reset).await.unwrap();
    assert_eq!(a.notice(REMOVED_NOTICE).await.as_deref(), Some("Tablet"));
    b.until_state("the second phone is removed", |state| {
        matches!(
            state,
            LinkState::Stopped {
                reason: Reason::NotPaired
            }
        )
    })
    .await;
    assert!(!scene.has_phone("Tablet"));

    // Step 12: the computer removes the first phone. It closes at once, and
    // a new try is refused.
    let hex = aichatrooms_remote::hex::encode(&a.public);
    guard("the revoke", scene.service.revoke_phone(&hex))
        .await
        .unwrap();
    a.until_state("the phone is removed", |state| {
        matches!(
            state,
            LinkState::Stopped {
                reason: Reason::NotPaired
            }
        )
    })
    .await;
    // A new try of the removed phone reaches the key check and is refused
    // with `NotPaired`. Only the computer can cause `Stopped { NotPaired }`:
    // the close comes in a protected packet, and the computer sends it only
    // for a key that is not in the list. Since issue #638 the client reads
    // that close also when it comes during its connect, and it dials again
    // by itself after a refused Retry token (section 8.5). A try that still
    // fails before the key check ends `Retrying`, and the phone tries again,
    // at most 5 times. No try may connect.
    let mut refused = false;
    for _ in 0..5 {
        let state = a.try_after_poke("the try of a removed phone ends").await;
        assert!(!connected(&state), "a removed phone connected: {state:?}");
        if matches!(
            state,
            LinkState::Stopped {
                reason: Reason::NotPaired
            }
        ) {
            refused = true;
            break;
        }
    }
    assert!(refused, "no try of the removed phone got `NotPaired`");
    assert!(!scene.has_phone("Pixel"));

    a.stop().await;
    b.stop().await;
    scene.stop().await;
}

/// The lanes of the slow-link test: small, so that a few messages pass the
/// byte limit (design 6.3 has 8 MiB and a credit of 256 KiB).
const SLOW_LANES: LaneLimits = LaneLimits {
    state: 1024,
    activity: 256,
    bytes: 64 * 1024,
    credit: 8 * 1024,
};

/// The second part (design 21.1): a phone on a slow link reads nothing and
/// acknowledges nothing, while the agents and the other phone go on. Its
/// lanes stay inside their limits, the hub and the window do not wait for
/// it, a call of the slow phone still gets its answer, and when it reads
/// again it gets one `core://resync` and then the state of the room.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remote_scenario_a_phone_on_a_slow_link() {
    let scene = Scene::start(Some(SLOW_LANES), Ports::shared().await).await;
    let folder = scene.home.join("projects").join("slow");
    std::fs::create_dir_all(&folder).unwrap();
    let mut fast = scene.pair("Pixel").await;
    let mut slow = scene.pair("Tablet").await;
    assert_eq!(
        fast.notice(NEW_PHONE_NOTICE).await.as_deref(),
        Some("Tablet")
    );
    let snapshot = fast
        .call(
            "create_room",
            json!({ "spec": args(&new_room("slow", &folder.to_string_lossy())) }),
        )
        .await
        .unwrap();
    let room = RoomId::from(snapshot["room"]["id"].as_str().unwrap());

    // A backlog in the lanes of the slow phone (review of PR #621, P1-2).
    // It reads nothing, so it sends no `Ack`: two messages of 4 KiB use the
    // credit, and three small ones then wait in the lanes. When it reads,
    // the five come in the order of the window.
    let backlog = [
        format!("big-1 {}", "y".repeat(4 * 1024)),
        format!("big-2 {}", "y".repeat(4 * 1024)),
        "small-1".to_owned(),
        "small-2".to_owned(),
        "small-3".to_owned(),
    ];
    for body in &backlog {
        post_message_with(&scene.core, room.clone(), draft("a", body))
            .await
            .unwrap();
    }
    until("the small messages wait in the lanes", || {
        scene
            .service
            .lane_stats(&slow.public)
            .iter()
            .any(|stats| stats.queued > 0)
    })
    .await;
    let mut seen = Vec::new();
    while seen.len() < backlog.len() {
        let body = body_of(&slow.event(MESSAGE_APPENDED).await);
        if backlog.contains(&body) {
            seen.push(body);
        }
    }
    assert!(seen == backlog, "the order of the backlog");

    // The slow phone stops to read. The messages of the room pass the byte
    // limit of its lanes several times.
    let count = 40;
    let filler = "x".repeat(4 * 1024);
    let mut slowest = Duration::ZERO;
    for n in 0..count {
        let start = std::time::Instant::now();
        post_message_with(
            &scene.core,
            room.clone(),
            draft("a", &format!("{n:03} {filler}")),
        )
        .await
        .unwrap();
        slowest = slowest.max(start.elapsed());
        // The other phone reads at its pace: each message, in the order of
        // the window.
        loop {
            let body = body_of(&fast.event(MESSAGE_APPENDED).await);
            if body.starts_with(&format!("{n:03} ")) {
                break;
            }
            assert!(!body.ends_with(&filler), "out of order: {}", &body[..3]);
        }
        for stats in scene.service.lane_stats(&slow.public) {
            assert!(stats.queued <= SLOW_LANES.bytes, "{stats:?}");
            assert!(
                stats.in_flight <= SLOW_LANES.credit + wire::EVENT_PAYLOAD_MAX,
                "{stats:?}"
            );
        }
    }
    // A post is one write of the store and one emit: it never waits for a
    // phone. The bound is wide for a busy machine; a post that waited for
    // the slow phone would wait for ever.
    assert!(
        slowest < Duration::from_secs(5),
        "a post waited {slowest:?}"
    );
    let stats = scene.service.lane_stats(&slow.public);
    assert_eq!(stats.len(), 1);
    assert!(
        stats[0].emptied >= 1,
        "the byte limit emptied the lanes: {stats:?}"
    );
    // A call of the slow phone does not wait for its events.
    let rooms = slow.call("list_rooms", json!({})).await.unwrap();
    assert!(rooms.to_string().contains("slow"), "{rooms}");

    // The slow phone reads again: one resync, then the read gives the
    // whole state.
    slow.event(CORE_RESYNC).await;
    let bodies: Vec<String> = messages(&slow, &room)
        .await
        .iter()
        .filter_map(|message| message["body"].as_str().map(str::to_owned))
        .filter(|body| body.ends_with(&filler))
        .collect();
    assert_eq!(bodies.len(), count);
    assert!(
        bodies.windows(2).all(|pair| pair[0] < pair[1]),
        "the read gives the order of the room"
    );

    fast.stop().await;
    slow.stop().await;
    scene.stop().await;
}
