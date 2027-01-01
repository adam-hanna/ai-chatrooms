//! The rig of the tests of the bridge (phone issue 2.1;
//! `docs/design-phone.md`, section 21.1): the real core with a
//! `FakeProvider` on a temporary data directory, the real remote service
//! with its bridge on 127.0.0.1 with no relay and no lookup, the key store
//! in memory, and the stand-in `ScriptedOs`. A phone is the real client of
//! the shared crate (`Link` on `IrohNetwork`), or raw frames on an `iroh`
//! connection (`test_phone`). No test touches the key store of the OS, a
//! public relay or a network outside 127.0.0.1. Each wait has a bound.

#![allow(dead_code, reason = "Each test binary uses a part of the helpers.")]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ai_chatrooms::cli_env::ProviderOptions;
use ai_chatrooms::commands::{create_room_with, get_room_with};
use ai_chatrooms::drivers::DriverFactory;
use ai_chatrooms::drivers::fake::{FakeControl, FakeProvider};
use ai_chatrooms::events::{EventSink, RecordingSink};
use ai_chatrooms::model::{
    MemberId, MemberState, ModeratorSettings, NewAgent, NewModerator, NewRoom, PermissionPreset,
    ProviderId, RoomId, RoomSettings,
};
use ai_chatrooms::remote::bridge::{BridgeParts, Hook};
use ai_chatrooms::remote::endpoint::{Limits, NetConfig, loopback_builder};
use ai_chatrooms::remote::notices::ScriptedOs;
use ai_chatrooms::remote::pairing::test_phone::{self, PhoneLink};
use ai_chatrooms::remote::phones::LaneLimits;
use ai_chatrooms::remote::{Parts, RemoteService, settings_with};
use ai_chatrooms::state::{CORE_SHUTDOWN_LIMIT, Core, CoreConfig, UpdateHold};
use aichatrooms_remote::client::{
    EndpointPlan, IrohNetwork, Link, LinkConfig, LinkEvent, SystemClock,
};
use aichatrooms_remote::identity::{self, DeviceKey, MemoryStore};
use aichatrooms_remote::view::{RemoteAccessChange, RemoteState};
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, Call, FrameError, PUSH_FRAME_MAX, Push, REPLY_FRAME_MAX, Reply,
};
use iroh::endpoint::{Connection, RecvStream};
use iroh::{Endpoint, SecretKey};
use serde_json::Value;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, mpsc};

/// The app version of both sides.
pub const APP: &str = env!("CARGO_PKG_VERSION");
/// The bound of each wait of a test that passes.
pub const WAIT: Duration = Duration::from_secs(20);
/// The provider of the agents.
pub const PROVIDER: &str = "fake";

/// A wait with a bound.
pub async fn guard<T>(what: &str, work: impl Future<Output = T>) -> T {
    match tokio::time::timeout(WAIT, work).await {
        Ok(out) => out,
        Err(_) => panic!("the step did not come in {WAIT:?}: {what}"),
    }
}

/// Waits until `check` is true, with a bound.
pub async fn until(what: &str, mut check: impl FnMut() -> bool) {
    guard(what, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

fn short_limits() -> Limits {
    Limits {
        handshake: Duration::from_secs(2),
        code_life: Duration::from_secs(30),
        unconfirmed_life: Duration::from_secs(60),
        hello: Duration::from_secs(5),
    }
}

/// The options of a rig.
#[derive(Default, Clone)]
pub struct Options {
    pub hook: Option<Hook>,
    pub lanes: Option<LaneLimits>,
    /// No other rig of this test program lives while this rig lives: for a
    /// test that binds the port of a closed endpoint again (issue #667).
    pub alone: bool,
}

/// Issue #667: the lock of the ports of one test program. A test that binds
/// the port of a closed endpoint again holds it to write ([`Ports::alone`],
/// [`Options::alone`]). Each other test of a program with such a test holds
/// it to read ([`Ports::shared`]; each [`Rig`] does) from before its first
/// bind to after its last one. So no other test of the program binds a port
/// while the test waits for its port: the port cannot go to the socket of
/// another test. In such a program no test holds two guards at a time: the
/// lock is fair, so a second read waits behind a write that waits for the
/// first read. [`PORTS_WAIT`] turns such a hang into a failure.
static PORTS: RwLock<()> = RwLock::const_new(());

/// The bound of each wait for [`PORTS`]. A test that waits for the lock does
/// not run yet, so the bound is the run time of the longest other test of
/// the program and a large margin.
pub const PORTS_WAIT: Duration = Duration::from_secs(120);

/// A guard of [`PORTS`].
pub enum Ports {
    Shared(#[allow(dead_code, reason = "Held for its drop.")] RwLockReadGuard<'static, ()>),
    Alone(#[allow(dead_code, reason = "Held for its drop.")] RwLockWriteGuard<'static, ()>),
}

impl Ports {
    /// The guard of a test that binds only new ports (port 0).
    pub async fn shared() -> Self {
        Self::Shared(ports_lock("to read", PORTS.read()).await)
    }

    /// The guard of a test that binds the port of a closed endpoint again.
    pub async fn alone() -> Self {
        Self::Alone(ports_lock("to write", PORTS.write()).await)
    }
}

async fn ports_lock<T>(how: &str, wait: impl Future<Output = T>) -> T {
    match tokio::time::timeout(PORTS_WAIT, wait).await {
        Ok(guard) => guard,
        Err(_) => panic!(
            "the lock PORTS of remote_rig did not come {how} in {PORTS_WAIT:?}: \
             does a test of this program hold two guards (two rigs) at a time?"
        ),
    }
}

/// The bound of [`port_frees`]. The file descriptor closes when a blocking
/// thread of tokio runs, normally less than a millisecond after the close.
/// 5 s is a margin of more than 1000 times for a slow or loaded CI runner,
/// and a socket that stays open for more seconds fails the test.
pub const PORT_FREE_WAIT: Duration = Duration::from_secs(5);

/// Waits until `socket` binds again, with the bound [`PORT_FREE_WAIT`]
/// (issue #667).
///
/// The close of an `iroh` endpoint does not close its UDP socket: the socket
/// closes when its last handle drops, and the `Drop` of the `netwatch`
/// socket closes the file descriptor in a blocking task of tokio that
/// nothing waits for. So the port can still be bound for a moment after the
/// close returns. While the socket stays open, each bind fails with
/// "address in use", and the wait fails at its bound. Each other error fails
/// at once. The caller holds [`Ports::alone`], so no socket of another test
/// can take the port meanwhile. The probe socket closes at once when it
/// drops.
pub async fn port_frees(socket: SocketAddr) {
    let start = tokio::time::Instant::now();
    loop {
        match std::net::UdpSocket::bind(socket) {
            Ok(_) => return,
            Err(error) if error.kind() != std::io::ErrorKind::AddrInUse => panic!(
                "{socket} does not bind after {:?}: {error}",
                start.elapsed()
            ),
            Err(error) if start.elapsed() >= PORT_FREE_WAIT => panic!(
                "{socket} is still in use after {:?}: {error}",
                start.elapsed()
            ),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

/// The core, the service and the stores of one test.
pub struct Rig {
    pub dir: tempfile::TempDir,
    pub data: PathBuf,
    pub repo: PathBuf,
    pub core: Arc<Core>,
    pub window: Arc<RecordingSink>,
    pub fake: FakeControl,
    pub service: Arc<RemoteService>,
    pub hold: UpdateHold,
    pub key_store: Arc<MemoryStore>,
    pub os: Arc<ScriptedOs>,
    options: Options,
    _ports: Ports,
}

impl Rig {
    /// A rig with remote access on and no phone.
    pub async fn start(options: Options) -> Self {
        let ports = if options.alone {
            Ports::alone().await
        } else {
            Ports::shared().await
        };
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let (provider, fake) = FakeProvider::new(PROVIDER);
        let window = Arc::new(RecordingSink::new());
        let config = CoreConfig::new(
            "test",
            "0",
            &data,
            vec![provider as Arc<dyn DriverFactory>],
            Arc::clone(&window) as Arc<dyn EventSink>,
            ProviderOptions::for_fake_providers(BTreeMap::new(), &[ProviderId::from(PROVIDER)]),
        );
        let core = Arc::new(Core::start_with(config).await.unwrap());
        fake.hold_core_token(core.weak_token());
        let key_store = Arc::new(MemoryStore::new());
        let os = Arc::new(ScriptedOs::new());
        let hold = UpdateHold::default();
        let service = Self::service(&core, &data, &key_store, &os, &hold, &options).await;
        service.change(RemoteAccessChange::TurnOn).await.unwrap();
        assert_eq!(service.state(), RemoteState::On);
        Self {
            dir,
            data,
            repo,
            core,
            window,
            fake,
            service,
            hold,
            key_store,
            os,
            options,
            _ports: ports,
        }
    }

    async fn service(
        core: &Arc<Core>,
        data: &std::path::Path,
        key_store: &Arc<MemoryStore>,
        os: &Arc<ScriptedOs>,
        hold: &UpdateHold,
        options: &Options,
    ) -> Arc<RemoteService> {
        let settings = settings_with(data, key_store.clone()).await;
        let mut bridge = BridgeParts::new(core, hold.clone());
        if let Some(hook) = &options.hook {
            bridge = bridge.with_hook(Arc::clone(hook));
        }
        if let Some(lanes) = options.lanes {
            bridge = bridge.with_lanes(lanes);
        }
        RemoteService::start_with_bridge(
            Parts {
                events: Arc::clone(core.events()),
                net: NetConfig::loopback(),
                limits: short_limits(),
                app_version: APP.to_owned(),
                computer_name: "Desk".to_owned(),
                os: Some(os.clone()),
                system_warning: None,
            },
            settings,
            bridge,
        )
    }

    /// Stops the service and starts a new one on the same files: a restart
    /// of the app with a new boot ID. The core stays.
    pub async fn restart_service(&mut self) {
        assert!(ai_chatrooms::remote::stop_service(&self.service).await);
        self.service = Self::service(
            &self.core,
            &self.data,
            &self.key_store,
            &self.os,
            &self.hold,
            &self.options,
        )
        .await;
        let state = self.service.settled(WAIT).await;
        assert_eq!(state, RemoteState::On);
    }

    /// The address of the endpoint on 127.0.0.1.
    pub fn addr(&self) -> SocketAddr {
        self.service
            .endpoint_addr()
            .unwrap()
            .ip_addrs()
            .copied()
            .find(SocketAddr::is_ipv4)
            .unwrap()
    }

    /// A room with a moderator and these agents (name, preset, prompt).
    pub async fn room(
        &self,
        name: &str,
        agents: &[(&str, PermissionPreset, &str)],
    ) -> (RoomId, Vec<MemberId>) {
        let spec = NewRoom {
            full_auto: false,
            name: name.to_owned(),
            brief: String::new(),
            repo_path: self.repo.to_string_lossy().into_owned(),
            agents: agents
                .iter()
                .map(|(name, preset, prompt)| NewAgent {
                    about: String::new(),
                    name: (*name).to_owned(),
                    role: "implementer".to_owned(),
                    provider: ProviderId::from(PROVIDER),
                    model: None,
                    effort: None,
                    prompt: (*prompt).to_owned(),
                    is_moderator: false,
                    worktree: false,
                    permission_preset: *preset,
                    context_policy: None,
                    compact_threshold: None,
                })
                .collect(),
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
        };
        let snapshot = create_room_with(&self.core, spec).await.unwrap();
        let ids = agents
            .iter()
            .map(|(name, _, _)| {
                snapshot
                    .members
                    .iter()
                    .find(|member| member.name == *name)
                    .unwrap()
                    .id
                    .clone()
            })
            .collect();
        (snapshot.room.id, ids)
    }

    /// Waits until each member of `room` has `state`.
    pub async fn wait_state(&self, room: &RoomId, member: &MemberId, state: MemberState) {
        guard("the state of a member", async {
            loop {
                let snapshot = get_room_with(&self.core, room.clone()).await.unwrap();
                if snapshot
                    .members
                    .iter()
                    .any(|view| view.id == *member && view.state == state)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    /// A new phone in the list of the service.
    pub async fn add_phone(&self, name: &str) -> Phone {
        let store = MemoryStore::new();
        let (key, _) = identity::load_or_make_device_key(&store).unwrap();
        let secret = SecretKey::from_bytes(key.secret_bytes());
        let public = *secret.public().as_bytes();
        self.service
            .add_phone_for_test(&public, name)
            .await
            .unwrap();
        Phone {
            key,
            secret,
            public,
        }
    }

    /// The real client of `phone`.
    pub async fn link(&self, phone: &Phone) -> Client {
        let net = Arc::new(
            IrohNetwork::bind(
                &phone.key,
                EndpointPlan::loopback(self.addr()),
                Arc::new(|| true),
            )
            .await
            .unwrap(),
        );
        let (link, events) = Link::start(
            LinkConfig {
                computer: *self.service.endpoint_id().unwrap().as_bytes(),
                relay: None,
                app_version: APP.to_owned(),
            },
            net.clone(),
            Arc::new(SystemClock),
        );
        Client { link, events, net }
    }

    /// A raw connection of `phone` up to its Welcome.
    pub async fn raw(&self, phone: &Phone) -> Raw {
        let endpoint = loopback_builder()
            .secret_key(phone.secret.clone())
            .bind()
            .await
            .unwrap();
        let link = test_phone::connect(&endpoint, self.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .unwrap();
        Raw { endpoint, link }
    }

    /// Stops the service, then the core. Each task of the bridge ends.
    pub async fn stop(self) {
        assert!(ai_chatrooms::remote::stop_service(&self.service).await);
        assert_eq!(
            self.service.bridge_tasks(),
            0,
            "a task of the bridge is left"
        );
        // No lane and no target of the fan-out point is left.
        until("each lane goes", || self.service.open_lanes() == 0).await;
        tokio::time::timeout(CORE_SHUTDOWN_LIMIT, self.core.shutdown())
            .await
            .expect("the shutdown returns in its limit");
    }
}

/// A paired phone: its device key.
pub struct Phone {
    pub key: DeviceKey,
    pub secret: SecretKey,
    pub public: [u8; 32],
}

/// The real client of a phone.
pub struct Client {
    pub link: Link,
    pub events: mpsc::Receiver<LinkEvent>,
    pub net: Arc<IrohNetwork>,
}

impl Client {
    /// Waits for the next Welcome.
    pub async fn welcome(&mut self) {
        loop {
            match guard("a Welcome", self.events.recv()).await {
                Some(LinkEvent::Welcome { .. }) => return,
                Some(_) => {}
                None => panic!("the link ended"),
            }
        }
    }

    /// The next push, with its `Ack`.
    pub async fn push(&mut self) -> Push {
        loop {
            match guard("a push", self.events.recv()).await {
                Some(LinkEvent::Push(push)) => {
                    let seq = match &push {
                        Push::Event { seq, .. } | Push::Notice { seq, .. } => *seq,
                    };
                    self.link.ack(seq).await;
                    return push;
                }
                Some(_) => {}
                None => panic!("the link ended"),
            }
        }
    }

    /// Stops the link and its endpoint.
    pub async fn stop(self) {
        guard("the stop of the link", self.link.stop()).await;
        assert_eq!(self.link.live_tasks(), 0);
        guard("the phone endpoint", self.net.close()).await;
    }
}

/// A raw connection of a phone.
pub struct Raw {
    pub endpoint: Endpoint,
    pub link: PhoneLink,
}

impl Raw {
    pub fn connection(&self) -> &Connection {
        &self.link.connection
    }

    /// One call on its own stream: the `Reply`, or the error of the read.
    pub async fn call(&self, call: &Call) -> Result<Reply, FrameError> {
        let (mut send, mut recv) = self.connection().open_bi().await.unwrap();
        wire::write_frame(&mut send, call, CALL_FRAME_MAX)
            .await
            .unwrap();
        send.finish().unwrap();
        wire::read_frame(&mut recv, REPLY_FRAME_MAX).await
    }

    /// The event stream of the computer.
    pub async fn events(&self) -> RecvStream {
        guard("the event stream", self.connection().accept_uni())
            .await
            .unwrap()
    }

    /// Sends a control frame.
    pub async fn control(&mut self, frame: &wire::FromPhone) {
        wire::write_frame(&mut self.link.send, frame, wire::CONTROL_FRAME_MAX)
            .await
            .unwrap();
    }

    pub async fn close(self) {
        self.link.connection.close(0u32.into(), b"");
        self.endpoint.close().await;
    }
}

/// The next push of an event stream.
pub async fn next_push(events: &mut RecvStream) -> Push {
    guard(
        "a push",
        wire::read_frame::<Push, _>(events, PUSH_FRAME_MAX),
    )
    .await
    .unwrap()
}

/// A call of `command` with `args`, with a new request ID for a change.
pub fn call_of(command: &str, args: Value) -> Call {
    let change = aichatrooms_remote::surface::command(command)
        .is_some_and(|rule| rule.effect == aichatrooms_remote::surface::Effect::Change);
    Call {
        command: command.to_owned(),
        args,
        request_id: change.then(|| wire::new_request_id().unwrap()),
        confirmation: None,
    }
}

/// The value of a `Done` reply.
pub fn done(reply: Result<Reply, FrameError>) -> Value {
    match reply {
        Ok(Reply::Done { value }) => value,
        other => panic!("not done: {other:?}"),
    }
}

/// The kind and the message of a `Failed` reply.
pub fn failed(reply: Result<Reply, FrameError>) -> (String, String) {
    match reply {
        Ok(Reply::Failed { kind, message }) => (kind, message),
        other => panic!("not failed: {other:?}"),
    }
}
