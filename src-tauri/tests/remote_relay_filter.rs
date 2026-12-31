//! The rules of `docs/design-phone.md`, section 8.5, with a relay server
//! inside the test process, on 127.0.0.1 (section 21.1, as
//! `spikes/remote-filter/`):
//!
//! - an unknown key gets no answer, outside and inside a pairing window;
//! - the pairing key passes only in its pairing window, and a session for
//!   `aichatrooms/pair/1` whose handshake proves another key is refused;
//! - a connection that the filter accepted by a key in the list, whose
//!   handshake proves another key, is refused (the case `relay-lies`);
//! - a device key equal to the pairing key or to the key of the computer is
//!   refused;
//! - a stalled handshake frees its slot;
//! - four paired phones in sessions with no relay leave the slots of
//!   strangers free, so a pairing still works;
//! - a paired phone connects 7 times in a minute, with no relay and through
//!   the relay, because the key check gives back the tries of a paired key
//!   (issue #628); a stranger still gets no answer after 5 tries from one
//!   address, also while a paired phone connects from that address; a
//!   removed phone counts as a stranger.
//!
//! This is the one test of the app with a relay (the exception of the common
//! rules of `docs/design-phone-issues.md`). Each socket binds to 127.0.0.1.
//! The endpoints use only the local relay (`RelayMode::Custom`), no address
//! lookup, and a DNS resolver with only a closed port on 127.0.0.1: no test
//! reaches the internet, a public relay or a DNS name.
//!
//! **The relay that lies.** The relay server of `iroh-relay` is honest. As in
//! the spike, a relay client with the key of P (the liar) carries the packets
//! of a device B, which has its own key, to the computer and back. The spike
//! gave B a custom transport of `iroh` (the feature
//! `unstable-custom-transports`); here B dials a plain UDP socket of the
//! liar on 127.0.0.1 as a direct address of the computer, so the test needs
//! no unstable feature of `iroh`. For the computer it is the same: the
//! packets come through the relay with the ID of P, and the handshake proves
//! the key of B.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_chatrooms::events::RecordingSink;
use ai_chatrooms::remote::endpoint::{GateCounts, Limits, NetConfig};
use ai_chatrooms::remote::notices::ScriptedOs;
use ai_chatrooms::remote::pairing::test_phone;
use ai_chatrooms::remote::{Parts, RemoteService, settings_with};
use aichatrooms_remote::hex;
use aichatrooms_remote::identity::MemoryStore;
use aichatrooms_remote::pairing::{PairFromComputer, PairFromPhone, PairRefusal};
use aichatrooms_remote::view::{PairingStep, RemoteAccessChange, RemoteState};
use aichatrooms_remote::wire::{CloseCode, REMOTE_ALPN};
use futures::{SinkExt as _, StreamExt as _};
use iroh::dns::DnsResolver;
use iroh::endpoint::{Builder, ConnectError, ConnectingError, ConnectionError, presets};
use iroh::tls::CaTlsConfig;
use iroh::{
    Endpoint, EndpointAddr, PublicKey, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
    TransportAddr,
};
use iroh_relay::RelayQuicConfig;
use iroh_relay::client::ClientBuilder;
use iroh_relay::protos::relay::{ClientToRelayMsg, Datagrams, RelayToClientMsg};
use iroh_relay::server::{
    AllowAll, CertConfig, QuicConfig, RelayConfig as RelayServerConfig, RelayUrls, Server,
    ServerConfig, TlsConfig,
};

const APP: &str = env!("CARGO_PKG_VERSION");
const WAIT: Duration = Duration::from_secs(10);
/// How long a device waits for an answer that must not come.
const NO_ANSWER: Duration = Duration::from_secs(3);

/// The local relay: its server, its map and its TLS roots.
struct Relay {
    _server: Server,
    map: RelayMap,
    url: RelayUrl,
    ca: CaTlsConfig,
}

async fn start_relay() -> Relay {
    let (certs, server_config) = iroh_relay::server::testing::self_signed_tls_certs_and_config();
    let https_listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let tls = TlsConfig::from_https_listener(
        https_listener,
        CertConfig::Manual {
            server_config: server_config.clone(),
        },
    )
    .unwrap();
    let relay_url = format!("https://{}", tls.https_bind_addr);
    let mut relay = RelayServerConfig::new((Ipv4Addr::LOCALHOST, 0));
    relay.tls = Some(tls);
    relay.key_cache_capacity = Some(1024);
    relay.access = Arc::new(AllowAll);
    relay.relay_urls = Some(RelayUrls::new([relay_url.parse().unwrap()]).unwrap());
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let https = server.https_addr().unwrap();
    let quic = server.quic_addr().unwrap();
    assert!(https.ip().is_loopback() && quic.ip().is_loopback());
    let url: RelayUrl = format!("https://{https}").parse().unwrap();
    let map: RelayMap =
        RelayConfig::new(url.clone(), Some(RelayQuicConfig::new(quic.port()))).into();
    Relay {
        _server: server,
        map,
        url,
        ca: CaTlsConfig::custom_roots(certs),
    }
}

/// Port 9 (discard) on loopback: a DNS query, if any, goes nowhere.
fn local_dns() -> DnsResolver {
    DnsResolver::with_nameserver(SocketAddr::from((Ipv4Addr::LOCALHOST, 9)))
}

/// A builder with the local relay only, no lookup, IPv4 loopback only.
fn local_builder(map: &RelayMap, ca: &CaTlsConfig) -> Builder {
    Endpoint::builder(presets::Minimal)
        .clear_address_lookup()
        .relay_mode(RelayMode::Custom(map.clone()))
        .ca_tls_config(ca.clone())
        .dns_resolver(local_dns())
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
}

struct Rig {
    relay: Relay,
    _os: Arc<ScriptedOs>,
    service: Arc<RemoteService>,
    _dir: tempfile::TempDir,
}

fn limits() -> Limits {
    Limits {
        handshake: Duration::from_secs(1),
        ..Limits::default()
    }
}

async fn rig() -> Rig {
    rig_with(limits()).await
}

async fn rig_with(limits: Limits) -> Rig {
    let relay = start_relay().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryStore::new());
    let os = Arc::new(ScriptedOs::new());
    let (map, ca) = (relay.map.clone(), relay.ca.clone());
    let settings = settings_with(dir.path(), store).await;
    let service = RemoteService::start_with(
        Parts {
            events: Arc::new(RecordingSink::new()),
            net: NetConfig::custom(Arc::new(move |_| local_builder(&map, &ca))),
            limits,
            app_version: APP.to_owned(),
            computer_name: "Desk".to_owned(),
            os: Some(os.clone()),
            system_warning: None,
        },
        settings,
    );
    service.change(RemoteAccessChange::TurnOn).await.unwrap();
    assert_eq!(service.state(), RemoteState::On);
    assert!(
        service.online(WAIT).await,
        "the computer did not reach the local relay"
    );
    Rig {
        relay,
        _os: os,
        service,
        _dir: dir,
    }
}

impl Rig {
    async fn device(&self, key: SecretKey) -> Endpoint {
        let endpoint = local_builder(&self.relay.map, &self.relay.ca)
            .secret_key(key)
            .bind()
            .await
            .unwrap();
        tokio::time::timeout(WAIT, endpoint.online()).await.unwrap();
        endpoint
    }

    /// The address of the computer with its relay only.
    fn by_relay(&self) -> EndpointAddr {
        EndpointAddr::new(self.service.endpoint_id().unwrap())
            .with_relay_url(self.relay.url.clone())
    }

    fn counts(&self) -> GateCounts {
        self.service.gate_counts().unwrap()
    }

    async fn code(&self) -> String {
        self.service
            .begin_pairing()
            .await
            .unwrap()
            .pairing
            .unwrap()
            .text
    }

    /// A whole pairing through the relay: the device key.
    async fn pair_phone(&self, name: &str) -> SecretKey {
        let device = SecretKey::generate();
        let text = self.code().await;
        let pairing = self.device(test_phone::pairing_key(&text).unwrap()).await;
        let frames = test_phone::pair(
            &pairing,
            self.by_relay(),
            &hello(&text, &device, name),
            WAIT,
        )
        .await
        .unwrap();
        assert!(
            matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
            "{frames:?}"
        );
        pairing.close().await;
        device
    }
}

fn hello(text: &str, device: &SecretKey, name: &str) -> PairFromPhone {
    test_phone::hello(
        &test_phone::secret_hex(text).unwrap(),
        name,
        &hex::encode(device.public().as_bytes()),
        APP,
    )
}

/// A device gets no answer: the connect does not complete.
///
/// "No answer" is the time limit: a refusal (`Incoming::refuse`) or a close
/// is an answer, and it fails here (review of PR #584, P2-4).
async fn no_answer(endpoint: &Endpoint, addr: EndpointAddr, alpn: &[u8]) {
    let result = tokio::time::timeout(NO_ANSWER, endpoint.connect(addr, alpn)).await;
    match result {
        Err(_elapsed) => {}
        Ok(Ok(_)) => panic!("the computer answered a device that it must ignore"),
        Ok(Err(error)) => panic!("the computer refused in place of no answer: {error}"),
    }
}

/// The handshake of `device` with the computer completes (the control: the
/// packets went through), and then the computer closes the connection. The
/// close code.
///
/// The computer closes right after its side of the handshake. On 127.0.0.1
/// that close can come before the connect of the device ends; the connect
/// then fails with the close code of the computer (review of PR #621,
/// P1-A). Both are the same refusal.
async fn handshake_then_close(device: &Endpoint, addr: EndpointAddr, alpn: &[u8]) -> u64 {
    let connection = match tokio::time::timeout(WAIT, device.connect(addr, alpn))
        .await
        .expect("no handshake in time")
    {
        Ok(connection) => connection,
        Err(error) => {
            return close_code_of_connect(&error)
                .unwrap_or_else(|| panic!("the handshake failed with no close: {error}"));
        }
    };
    match tokio::time::timeout(WAIT, connection.closed())
        .await
        .expect("the computer did not close the connection")
    {
        iroh::endpoint::ConnectionError::ApplicationClosed(close) => close.error_code.into_inner(),
        other => panic!("not a close of the computer: {other:?}"),
    }
}

/// The close code of the computer in a failed connect, if it has one.
/// `iroh` 1.7 `Endpoint::connect` gives a close during the handshake as
/// `ConnectError::Connecting` with a `ConnectingError::ConnectionError`; it
/// never gives `ConnectError::Connection`. The client reads it the same way
/// (`client.rs`, `ending_of_connect`, issue #638).
fn close_code_of_connect(error: &ConnectError) -> Option<u64> {
    let source = match error {
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => source,
        _ => return None,
    };
    match source {
        ConnectionError::ApplicationClosed(close) => Some(close.error_code.into_inner()),
        _ => None,
    }
}

#[tokio::test]
async fn an_unknown_key_gets_no_answer_outside_and_inside_a_pairing_window() {
    let rig = rig().await;
    let stranger = rig.device(SecretKey::generate()).await;
    for alpn in [
        aichatrooms_remote::wire::PAIR_ALPN,
        aichatrooms_remote::wire::REMOTE_ALPN,
    ] {
        no_answer(&stranger, rig.by_relay(), alpn).await;
    }
    let outside = rig.counts();
    assert!(outside.ignored > 0, "the filter saw no packet: {outside:?}");
    assert_eq!((outside.stranger_tries, outside.stranger_slots), (0, 0));

    let _text = rig.code().await;
    let stranger = rig.device(SecretKey::generate()).await;
    for alpn in [
        aichatrooms_remote::wire::PAIR_ALPN,
        aichatrooms_remote::wire::REMOTE_ALPN,
    ] {
        no_answer(&stranger, rig.by_relay(), alpn).await;
    }
    let inside = rig.counts();
    assert!(inside.ignored > outside.ignored);
    assert_eq!((inside.stranger_tries, inside.stranger_slots), (0, 0));
    assert_eq!(
        rig.service.view().pairing.unwrap().step,
        PairingStep::ShowCode
    );
}

#[tokio::test]
async fn the_pairing_key_passes_only_in_its_pairing_window() {
    let rig = rig().await;
    let text = rig.code().await;
    let device = SecretKey::generate();
    // "Cancel" ends the window: the pairing key is ignored like each unknown
    // key.
    rig.service.cancel_pairing();
    let pairing = rig.device(test_phone::pairing_key(&text).unwrap()).await;
    no_answer(
        &pairing,
        rig.by_relay(),
        aichatrooms_remote::wire::PAIR_ALPN,
    )
    .await;
    assert_eq!(rig.counts().stranger_tries, 0);
    pairing.close().await;

    // In its window, the pairing key pairs.
    let text = rig.code().await;
    let pairing = rig.device(test_phone::pairing_key(&text).unwrap()).await;
    let frames = test_phone::pair(
        &pairing,
        rig.by_relay(),
        &hello(&text, &device, "Pixel"),
        WAIT,
    )
    .await
    .unwrap();
    assert!(
        matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
        "{frames:?}"
    );
    // The answer ended the window: the same key is ignored again. A new
    // endpoint: the first one learned a direct address of the computer in
    // its session (the stated limit of section 8.5).
    pairing.close().await;
    let again = rig.device(test_phone::pairing_key(&text).unwrap()).await;
    no_answer(&again, rig.by_relay(), aichatrooms_remote::wire::PAIR_ALPN).await;
    assert_eq!(rig.counts().stranger_tries, 1);
}

#[tokio::test]
async fn a_pairing_session_whose_handshake_proves_another_key_is_refused() {
    let rig = rig().await;
    let text = rig.code().await;
    let pairing_key = test_phone::pairing_key(&text).unwrap();
    // The liar carries the packets of B under the pairing key.
    let liar = Liar::start(&rig, pairing_key).await;
    let b = loopback_device(SecretKey::generate()).await;
    // The filter let it in (one try of a stranger), the handshake completed
    // and proved the key of B, and the key check closed it with code 0 and
    // no frame (section 7.4: a pairing connection has no close code).
    let code = handshake_then_close(
        &b,
        liar.as_computer(&rig),
        aichatrooms_remote::wire::PAIR_ALPN,
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(rig.counts().stranger_tries, 1);
    wait_until(|| rig.counts().stranger_slots == 0).await;
    // The code is not used: the real phone still pairs.
    assert_eq!(
        rig.service.view().pairing.unwrap().step,
        PairingStep::ShowCode
    );
    let pairing = rig.device(test_phone::pairing_key(&text).unwrap()).await;
    let frames = test_phone::pair(
        &pairing,
        rig.by_relay(),
        &hello(&text, &SecretKey::generate(), "Pixel"),
        WAIT,
    )
    .await
    .unwrap();
    assert!(
        matches!(frames.last(), Some(PairFromComputer::Paired { .. })),
        "{frames:?}"
    );
}

#[tokio::test]
async fn a_relay_that_lies_with_a_key_of_the_list_gets_no_session() {
    let rig = rig().await;
    let phone_p = rig.pair_phone("P").await;
    // The liar labels the packets of B with the key of P, a key of the list.
    let liar = Liar::start(&rig, phone_p.clone()).await;
    let b = loopback_device(SecretKey::generate()).await;
    let accepted = rig.counts().accepted;
    // The handshake completes through the liar and proves the key of B, not
    // a key of the list: the computer closes with `NotPaired`, before any
    // Welcome.
    let code = handshake_then_close(
        &b,
        liar.as_computer(&rig),
        aichatrooms_remote::wire::REMOTE_ALPN,
    )
    .await;
    assert_eq!(
        code,
        u64::from(aichatrooms_remote::wire::CloseCode::NotPaired.code())
    );
    // The control: the filter accepted the packets of B by the key of P.
    assert!(
        rig.counts().accepted > accepted,
        "the liar did not reach the filter"
    );
    assert_eq!(rig.service.live_sessions(), 0);
    // The slot of P is free again, and no try of a stranger counted.
    wait_until(|| rig.counts().key_slots.is_empty()).await;
    assert_eq!(rig.counts().stranger_tries, 1, "only the pairing of P");
    // P itself still connects.
    let p = rig.device(phone_p).await;
    let link = test_phone::connect(&p, rig.by_relay(), APP, WAIT)
        .await
        .unwrap();
    assert!(matches!(
        link.welcome,
        aichatrooms_remote::wire::FromComputer::Welcome { .. }
    ));
}

#[tokio::test]
async fn a_device_key_equal_to_the_pairing_key_or_to_the_key_of_the_computer_is_refused() {
    let rig = rig().await;
    let text = rig.code().await;
    let pairing_key = test_phone::pairing_key(&text).unwrap();
    let pairing = rig.device(pairing_key.clone()).await;
    let frames = test_phone::pair(
        &pairing,
        rig.by_relay(),
        &hello(&text, &pairing_key, "Pixel"),
        WAIT,
    )
    .await
    .unwrap();
    assert_eq!(
        frames,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );
    pairing.close().await;

    let text = rig.code().await;
    let computer = rig.service.endpoint_id().unwrap();
    let pairing = rig.device(test_phone::pairing_key(&text).unwrap()).await;
    let hello = test_phone::hello(
        &test_phone::secret_hex(&text).unwrap(),
        "Pixel",
        &hex::encode(computer.as_bytes()),
        APP,
    );
    let frames = test_phone::pair(&pairing, rig.by_relay(), &hello, WAIT)
        .await
        .unwrap();
    assert_eq!(
        frames,
        vec![PairFromComputer::Refused {
            reason: PairRefusal::BadDeviceKey
        }]
    );
    assert!(rig.service.view().phones.is_empty());
}

#[tokio::test]
async fn a_stalled_handshake_frees_its_slot() {
    let rig = rig().await;
    let text = rig.code().await;
    let liar = Liar::start(&rig, test_phone::pairing_key(&text).unwrap()).await;
    // The answers of the computer never reach B: the handshake stalls.
    liar.drop_answers();
    let b = loopback_device(SecretKey::generate()).await;
    let dial = {
        let addr = liar.as_computer(&rig);
        let b = b.clone();
        tokio::spawn(async move {
            let _ =
                tokio::time::timeout(WAIT, b.connect(addr, aichatrooms_remote::wire::PAIR_ALPN))
                    .await;
        })
    };
    wait_until(|| rig.counts().stranger_slots == 1).await;
    let held = tokio::time::Instant::now();
    // The limit of the test is 1 s (`Limits::handshake`; the app has 10 s).
    wait_until(|| rig.counts().stranger_slots == 0).await;
    let freed = held.elapsed();
    assert!(
        freed <= limits().handshake + Duration::from_millis(500),
        "{freed:?}"
    );
    assert_eq!(rig.counts().stranger_tries, 1);
    dial.abort();
}

#[tokio::test]
async fn a_take_over_ends_a_stalled_handshake_of_the_key_before_its_time_limit() {
    // Issue #638 (review of PR #642): the accept loop drops a handshake whose
    // slot a newer connection of the same key took over. The time limit of
    // a handshake is longer than each wait of this test, so only the
    // take-over can end it.
    let rig = rig_with(Limits {
        handshake: Duration::from_secs(120),
        ..Limits::default()
    })
    .await;
    let phone_p = rig.pair_phone("P").await;
    let short = aichatrooms_remote::pairing::short_key(phone_p.public().as_bytes());
    // The liar labels the packets of B with the key of P: B takes a slot of
    // that key. No answer reaches B, and after the first packets no packet
    // of B reaches the computer: the handshake stalls.
    let liar = Liar::start(&rig, phone_p.clone()).await;
    liar.drop_answers();
    let b = loopback_device(SecretKey::generate()).await;
    let dial = {
        let addr = liar.as_computer(&rig);
        let b = b.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(WAIT, b.connect(addr, REMOTE_ALPN)).await;
        })
    };
    wait_until(|| rig.counts().handshakes == 1).await;
    liar.drop_requests();
    assert_eq!(rig.counts().key_slots, vec![(short.clone(), 1)]);
    // The test holds the other slot of the key.
    let held = rig.service.hold_key_slots(&phone_p.public(), 2).unwrap();
    assert_eq!(held.len(), 1);
    // P connects with no relay. Its key check finds no free slot of its key
    // and takes over both: the stalled handshake ends.
    let p = loopback_device(phone_p).await;
    let link = test_phone::connect(&p, rig.service.endpoint_addr().unwrap(), APP, WAIT)
        .await
        .unwrap();
    assert!(matches!(
        link.welcome,
        aichatrooms_remote::wire::FromComputer::Welcome { .. }
    ));
    assert!(held[0].is_taken_over());
    wait_until(|| rig.counts().handshakes == 0).await;
    assert_eq!(rig.counts().key_slots, vec![(short, 1)]);
    dial.abort();
}

#[tokio::test]
async fn four_paired_phones_with_no_relay_leave_the_slots_of_strangers_free() {
    let rig = rig().await;
    let mut links = Vec::new();
    let mut endpoints = Vec::new();
    for n in 0..4 {
        let device = rig.pair_phone(&format!("Phone {n}")).await;
        // A session with no relay: the phone dials the direct address.
        let phone = loopback_device(device).await;
        let link = test_phone::connect(&phone, rig.service.endpoint_addr().unwrap(), APP, WAIT)
            .await
            .unwrap();
        links.push(link);
        endpoints.push(phone);
    }
    assert_eq!(rig.service.live_sessions(), 4);
    let counts = rig.counts();
    // Each session moved from a slot of a stranger to a slot of its key.
    assert_eq!(counts.stranger_slots, 0, "{counts:?}");
    assert_eq!(counts.key_slots.len(), 4, "{counts:?}");
    assert!(counts.key_slots.iter().all(|(_, slots)| *slots == 1));
    // A pairing still works.
    rig.pair_phone("Fifth").await;
    assert_eq!(rig.service.view().phones.len(), 5);
    for link in &links {
        assert!(link.connection.close_reason().is_none());
    }
}

/// One session of a paired phone: it gets the Welcome, then it closes, and
/// the computer ends the session and frees each slot of the key.
///
/// The wait for the slots keeps the tries of each connect apart: a slot can
/// end a little after the session, and a dial by the relay of an endpoint
/// that knows the direct address can also start a second handshake by the
/// other route, which holds a slot until it ends. Since issue #638 a new
/// session with no free slot takes over those slots, but a take-over is not
/// the subject of this test: it is about the tries.
async fn one_session(rig: &Rig, phone: &Endpoint, addr: EndpointAddr, what: &str) {
    let link = test_phone::connect(phone, addr, APP, WAIT)
        .await
        .unwrap_or_else(|error| panic!("{what}: {error}"));
    link.connection.close(0u32.into(), b"");
    wait_until(|| rig.service.live_sessions() == 0 && rig.counts().key_slots.is_empty()).await;
}

#[tokio::test]
async fn a_paired_phone_connects_seven_times_in_a_minute() {
    // Issue #628: each connection with no relay is a try of a stranger and
    // of its address until the key check; the key check gives them back.
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let paired = rig.counts().stranger_tries;
    let direct = loopback_device(device.clone()).await;
    for n in 0..7 {
        one_session(
            &rig,
            &direct,
            rig.service.endpoint_addr().unwrap(),
            &format!("session {n} with no relay"),
        )
        .await;
    }
    // The relay path: after the first session, `iroh` sends the first
    // packet of a new connection to the direct address that it learned, so
    // such a session can count as a try of the address (review of PR #621).
    // The key check gives it back too.
    let relayed = rig.device(device).await;
    for n in 0..7 {
        one_session(
            &rig,
            &relayed,
            rig.by_relay(),
            &format!("session {n} by the relay"),
        )
        .await;
    }
    let counts = rig.counts();
    assert_eq!(counts.stranger_tries, paired, "{counts:?}");
    assert_eq!(counts.sources, 0, "{counts:?}");
}

#[tokio::test]
async fn a_stranger_gets_no_answer_after_five_tries_while_a_paired_phone_connects() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let phone = loopback_device(device).await;
    let stranger = loopback_device(SecretKey::generate()).await;
    let addr = rig.service.endpoint_addr().unwrap();
    // Both on 127.0.0.1: one source address.
    for n in 0..5 {
        let code = handshake_then_close(&stranger, addr.clone(), REMOTE_ALPN).await;
        assert_eq!(code, u64::from(CloseCode::NotPaired.code()), "try {n}");
        if n < 4 {
            one_session(&rig, &phone, addr.clone(), &format!("session {n}")).await;
        }
    }
    // 9 connections from the address in this minute, 5 of the stranger.
    no_answer(&stranger, addr.clone(), REMOTE_ALPN).await;
    // The phone is behind the same address, and the loop cannot see its key
    // before the handshake: it waits for the minute too, or uses the relay.
    no_answer(&phone, addr, REMOTE_ALPN).await;
}

#[tokio::test]
async fn a_removed_phone_counts_as_a_stranger() {
    let rig = rig().await;
    let device = rig.pair_phone("Pixel").await;
    let phone = loopback_device(device.clone()).await;
    let addr = rig.service.endpoint_addr().unwrap();
    one_session(&rig, &phone, addr.clone(), "the paired phone").await;
    rig.service
        .revoke_phone(&hex::encode(device.public().as_bytes()))
        .await
        .unwrap();
    for n in 0..5 {
        let code = handshake_then_close(&phone, addr.clone(), REMOTE_ALPN).await;
        assert_eq!(code, u64::from(CloseCode::NotPaired.code()), "try {n}");
    }
    no_answer(&phone, addr, REMOTE_ALPN).await;
}

// ---------------------------------------------------------------------------
// The relay that lies

/// A device with no relay, on 127.0.0.1 only.
async fn loopback_device(key: SecretKey) -> Endpoint {
    ai_chatrooms::remote::endpoint::loopback_builder()
        .secret_key(key)
        .bind()
        .await
        .unwrap()
}

/// A relay client with the key of P that carries the UDP datagrams of B to
/// the computer, and the datagrams of the computer back to B.
struct Liar {
    addr: SocketAddr,
    answers: Arc<AtomicBool>,
    requests: Arc<AtomicBool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Liar {
    async fn start(rig: &Rig, key_of_p: SecretKey) -> Self {
        let computer: PublicKey = rig.service.endpoint_id().unwrap();
        let tls = rig
            .relay
            .ca
            .client_config(iroh::tls::default_provider())
            .unwrap();
        let client = tokio::time::timeout(
            WAIT,
            ClientBuilder::new(rig.relay.url.clone(), key_of_p, local_dns())
                .tls_client_config(tls)
                .connect(),
        )
        .await
        .unwrap()
        .unwrap();
        let (mut stream, mut sink) = client.split();
        let socket = Arc::new(
            tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap(),
        );
        let addr = socket.local_addr().unwrap();
        let peer: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let answers = Arc::new(AtomicBool::new(true));
        let requests = Arc::new(AtomicBool::new(true));

        let up = {
            let socket = Arc::clone(&socket);
            let peer = Arc::clone(&peer);
            let requests = Arc::clone(&requests);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                while let Ok((len, from)) = socket.recv_from(&mut buf).await {
                    *peer.lock().unwrap() = Some(from);
                    if !requests.load(Ordering::SeqCst) {
                        continue;
                    }
                    let msg = ClientToRelayMsg::Datagrams {
                        dst_endpoint_id: computer,
                        datagrams: Datagrams::from(&buf[..len]),
                    };
                    if sink.send(msg).await.is_err() {
                        break;
                    }
                }
            })
        };
        let down = {
            let answers = Arc::clone(&answers);
            tokio::spawn(async move {
                while let Some(Ok(msg)) = stream.next().await {
                    let RelayToClientMsg::Datagrams {
                        remote_endpoint_id,
                        datagrams,
                    } = msg
                    else {
                        continue;
                    };
                    if remote_endpoint_id != computer || !answers.load(Ordering::SeqCst) {
                        continue;
                    }
                    let Some(to) = *peer.lock().unwrap() else {
                        continue;
                    };
                    let size = datagrams
                        .segment_size
                        .map(|size| usize::from(size.get()))
                        .unwrap_or(datagrams.contents.len());
                    for chunk in datagrams.contents.chunks(size.max(1)) {
                        let _ = socket.send_to(chunk, to).await;
                    }
                }
            })
        };
        Self {
            addr,
            answers,
            requests,
            tasks: vec![up, down],
        }
    }

    /// The computer as B sees it: a direct address that is the liar.
    fn as_computer(&self, rig: &Rig) -> EndpointAddr {
        EndpointAddr::from_parts(
            rig.service.endpoint_id().unwrap(),
            [TransportAddr::Ip(self.addr)],
        )
    }

    fn drop_answers(&self) {
        self.answers.store(false, Ordering::SeqCst);
    }

    /// No packet of B reaches the computer any more.
    fn drop_requests(&self) {
        self.requests.store(false, Ordering::SeqCst);
    }
}

impl Drop for Liar {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn wait_until(mut check: impl FnMut() -> bool) {
    let start = tokio::time::Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "the condition did not come in time");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn the_rig_uses_no_public_service() {
    // The relay URL of the rig is on 127.0.0.1, and the DNS resolver has only
    // a closed port on 127.0.0.1.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let relay = start_relay().await;
        assert!(relay.url.to_string().starts_with("https://127.0.0.1:"));
    });
}
