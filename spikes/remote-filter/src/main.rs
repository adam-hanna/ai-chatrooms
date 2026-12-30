//! Spike S0 of the phone design (issue #518, `docs/design-phone.md`, section 8.5).
//!
//! Throwaway code. Not product code.
//!
//! The question: when endpoint A (the computer) refuses endpoint B (a device that is not
//! paired) on a relay path, does B learn a direct IP address of A?
//!
//! One process starts:
//!
//! - a relay server of the `iroh-relay` crate, on 127.0.0.1 only;
//! - endpoint A, with a router and a check (the case);
//! - endpoint B, which dials A with the endpoint ID of A and the relay URL only.
//!
//! Network rules (issue #518): each socket binds to 127.0.0.1. Each endpoint has
//! `RelayMode::Custom` with the local relay only, no address lookup (no `presets::N0`, an
//! explicit `clear_address_lookup`), no port mapper (the cargo feature is off), and a DNS
//! resolver that has only a closed port on 127.0.0.1 as its name server. The relay URL is an
//! IP address, so no name lookup is necessary. Each key is random and lives in memory only.
//! The program prints no secret key and no endpoint ID: it says "A" and "B".
//!
//! Run: `cargo run --manifest-path spikes/remote-filter/Cargo.toml -- [ROUNDS] [CASE...]`.
//! The cases: `filter-ignore`, `filter-ignore-classic-kx`, `filter-reject`,
//! `filter-accept` (the control), `after-handshake`, `relay-lies` (see `liar.rs`). With no case, the program runs each case. With no rounds, 3 rounds.
//! The trace of each round goes to `spikes/remote-filter/target/trace/<case>-<round>.log`
//! (git ignores `target/`).

use std::{
    collections::BTreeSet,
    io::Write as _,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

mod liar;

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
    TransportAddr, Watcher as _,
    dns::DnsResolver,
    endpoint::{
        AfterHandshakeOutcome, Connection, EndpointHooks, Incoming, IncomingAddr, PathEvent,
        presets,
    },
    protocol::{AcceptError, IncomingFilterOutcome, ProtocolHandler, Router},
    tls::CaTlsConfig,
};
use iroh_relay::{
    RelayQuicConfig,
    server::{
        AllowAll, CertConfig, QuicConfig, RelayConfig as RelayServerConfig, RelayUrls, Server,
        ServerConfig, TlsConfig,
    },
};
use n0_future::StreamExt as _;
use tracing_subscriber::{EnvFilter, fmt::MakeWriter, layer::SubscriberExt as _};

const ALPN: &[u8] = b"aichatrooms/spike-s0/1";

/// How long B tries to connect before it gives up.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
/// How long the program watches B after the connect ends (holepunching, late packets).
const OBSERVE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    /// `RouterBuilder::incoming_filter` returns `Ignore` for B on the relay path.
    FilterIgnore,
    /// As `FilterIgnore`, but B offers no post-quantum key exchange. Its TLS ClientHello
    /// then fits in one QUIC Initial packet, so `Incoming::decrypt().alpns()` can read it.
    FilterIgnoreClassicKx,
    /// `RouterBuilder::incoming_filter` returns `Reject` for B on the relay path.
    FilterReject,
    /// The control: the filter returns `Accept`. B must learn the direct address of A.
    FilterAccept,
    /// No filter. `EndpointHooks::after_handshake` on A rejects B.
    AfterHandshake,
    /// A relay that lies: the packets of B come through the relay with the endpoint ID of
    /// P, a key in the list of A. The filter accepts P; `after_handshake` refuses B by
    /// the key that the handshake proved. See `liar.rs`.
    RelayLies,
}

impl Case {
    const ALL: [Case; 6] = [
        Case::FilterIgnore,
        Case::FilterIgnoreClassicKx,
        Case::FilterReject,
        Case::FilterAccept,
        Case::AfterHandshake,
        Case::RelayLies,
    ];

    fn name(self) -> &'static str {
        match self {
            Case::FilterIgnore => "filter-ignore",
            Case::FilterIgnoreClassicKx => "filter-ignore-classic-kx",
            Case::FilterReject => "filter-reject",
            Case::FilterAccept => "filter-accept",
            Case::AfterHandshake => "after-handshake",
            Case::RelayLies => "relay-lies",
        }
    }

    fn parse(s: &str) -> Result<Case> {
        Case::ALL
            .into_iter()
            .find(|c| c.name() == s)
            .with_context(|| format!("unknown case {s:?}"))
    }
}

// ---------------------------------------------------------------------------------------
// Trace capture: every event of iroh and noq goes into one buffer in memory.
// ---------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct TraceBuffer(Arc<Mutex<Vec<u8>>>);

impl TraceBuffer {
    fn take(&self) -> String {
        let mut buf = self.0.lock().unwrap_or_else(|p| p.into_inner());
        String::from_utf8_lossy(&std::mem::take(&mut *buf)).into_owned()
    }
}

struct TraceWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for TraceWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut buf = self.0.lock().unwrap_or_else(|p| p.into_inner());
        buf.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for TraceBuffer {
    type Writer = TraceWriter;
    fn make_writer(&'a self) -> Self::Writer {
        TraceWriter(self.0.clone())
    }
}

// ---------------------------------------------------------------------------------------
// The local relay server.
// ---------------------------------------------------------------------------------------

/// Starts a relay server on 127.0.0.1 with a self-signed certificate. Returns the server
/// (it stops when dropped), the relay map for the endpoints and the CA config that trusts
/// the certificate.
async fn start_local_relay() -> Result<(
    Server,
    RelayMap,
    RelayUrl,
    CaTlsConfig,
    BTreeSet<SocketAddr>,
)> {
    let (certs, server_config) = iroh_relay::server::testing::self_signed_tls_certs_and_config();
    let https_listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let tls = TlsConfig::from_https_listener(
        https_listener,
        CertConfig::Manual {
            server_config: server_config.clone(),
        },
    )
    .context("tls config")?;
    let relay_url = format!("https://{}", tls.https_bind_addr);

    let mut relay = RelayServerConfig::new((Ipv4Addr::LOCALHOST, 0));
    relay.tls = Some(tls);
    relay.key_cache_capacity = Some(1024);
    relay.access = Arc::new(AllowAll);
    relay.relay_urls = Some(RelayUrls::new([relay_url.parse()?]).context("relay urls")?);

    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new((Ipv4Addr::LOCALHOST, 0)));

    let server = Server::spawn(config).await.context("spawn relay server")?;
    let https = server.https_addr().context("relay has no https address")?;
    let quic = server.quic_addr().context("relay has no quic address")?;
    for addr in [https, quic] {
        if !addr.ip().is_loopback() {
            bail!("the relay bound to a non-loopback address: {addr}");
        }
    }
    let url: RelayUrl = format!("https://{https}").parse()?;
    let map: RelayMap =
        RelayConfig::new(url.clone(), Some(RelayQuicConfig::new(quic.port()))).into();
    Ok((
        server,
        map,
        url,
        CaTlsConfig::custom_roots(certs),
        BTreeSet::from([https, quic]),
    ))
}

// ---------------------------------------------------------------------------------------
// The endpoints.
// ---------------------------------------------------------------------------------------

/// Port 9 (discard) on loopback: a DNS query, if any, goes nowhere.
fn local_dns() -> DnsResolver {
    DnsResolver::with_nameserver(SocketAddr::from((Ipv4Addr::LOCALHOST, 9)))
}

/// A builder with no public service: the local relay only, no address lookup, IPv4
/// loopback only, a DNS resolver that cannot reach a name server.
fn local_builder(relay: &RelayMap, ca: &CaTlsConfig) -> Result<iroh::endpoint::Builder> {
    // presets::Minimal sets only the crypto provider (iroh 1.7.0, src/endpoint/presets.rs).
    let builder = Endpoint::builder(presets::Minimal)
        .clear_address_lookup()
        .relay_mode(RelayMode::Custom(relay.clone()))
        .ca_tls_config(ca.clone())
        .dns_resolver(local_dns())
        .clear_ip_transports()
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .context("bind addr")?;
    Ok(builder)
}

fn check_loopback(ep: &Endpoint, label: &str) -> Result<()> {
    let sockets = ep.bound_sockets();
    if sockets.is_empty() {
        bail!("{label} has no bound socket");
    }
    for s in sockets {
        if !s.ip().is_loopback() {
            bail!("{label} bound to a non-loopback address: {s}");
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct Echo;

impl ProtocolHandler for Echo {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        connection.closed().await;
        Ok(())
    }
}

/// The hook of the cases `after-handshake` and `relay-lies`: it allows only the key P (the
/// list of A), by the key that the TLS handshake proved. So it rejects B.
#[derive(Debug)]
struct AllowOnlyAfterHandshake {
    allowed: EndpointId,
    calls: Arc<AtomicUsize>,
}

impl EndpointHooks for AllowOnlyAfterHandshake {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if conn.remote_id() == self.allowed {
            AfterHandshakeOutcome::Accept
        } else {
            AfterHandshakeOutcome::Reject {
                error_code: 1u32.into(),
                reason: b"not paired".to_vec(),
            }
        }
    }
}

/// What the filter of A saw.
#[derive(Debug, Default)]
struct FilterLog {
    relay_from_b: usize,
    /// Case `relay-lies`: relay packets with the endpoint ID of P (in the list of A).
    relay_from_listed: usize,
    relay_from_other: usize,
    ip: Vec<SocketAddr>,
    custom: usize,
    /// `Incoming::decrypt().alpns()` gave the ALPN of the spike.
    alpn_read: usize,
    /// `Incoming::decrypt().alpns()` gave `None`.
    alpn_none: usize,
    /// `Incoming::decrypt().alpns()` gave other names.
    alpn_other: Vec<String>,
}

fn describe(addr: &TransportAddr) -> String {
    match addr {
        TransportAddr::Ip(a) => format!("ip {a}"),
        TransportAddr::Relay(_) => "relay".to_string(),
        other => format!("{other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// One round of one case.
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Observation {
    connect: String,
    /// Direct addresses of A that B learned, by source.
    from_paths: BTreeSet<SocketAddr>,
    from_path_events: BTreeSet<SocketAddr>,
    from_remote_info: BTreeSet<SocketAddr>,
    /// Remote candidates in the trace event `iroh::_events::qnt::init` of B.
    from_qnt_event: BTreeSet<SocketAddr>,
    /// Addresses in the QUIC frames `ADD_IPV4_ADDRESS` and `ADD_IPV6_ADDRESS` that B got
    /// (noq trace "got frame ADD_IPV_4_ADDRESS ... addr: <address>").
    from_add_address_frames: BTreeSet<SocketAddr>,
    /// Source addresses of the datagrams that B got directly over IP (iroh trace
    /// "datagram received src=Ip(<address>)").
    from_direct_datagrams: BTreeSet<SocketAddr>,
    /// Trace lines of B (span `endpoint{id=<B>}` or `me=<B>`) that hold an address of A.
    b_trace_lines_with_a_addr: usize,
    /// Trace lines of the relay server that hold an address of A. The relay sees the
    /// address of each client: this is expected, and it is not a leak to B.
    relay_trace_lines_with_a_addr: usize,
    /// Trace lines that hold an address of A and that are not of A, B or the relay. The
    /// spike reads them by hand when this is not 0.
    other_trace_lines_with_a_addr: usize,
    path_events: Vec<String>,
    remote_info: Vec<String>,
    a_send_relay: u64,
    a_send_ipv4: u64,
    a_holepunch: u64,
    b_recv_data_relay: u64,
    b_recv_data_ipv4: u64,
    b_holepunch: u64,
    filter: FilterLog,
    hook_calls: usize,
    /// The direct addresses of A: the reference for "learned".
    a_direct: BTreeSet<SocketAddr>,
    /// The addresses of the local relay server (HTTPS and QUIC).
    relay_addrs: BTreeSet<SocketAddr>,
}

impl Observation {
    /// The direct addresses of A that B saw in any source.
    fn learned(&self) -> BTreeSet<SocketAddr> {
        self.seen().intersection(&self.a_direct).copied().collect()
    }

    /// Each IP address that B saw in any source (A, the relay, or another).
    fn seen(&self) -> BTreeSet<SocketAddr> {
        let mut all = BTreeSet::new();
        all.extend(&self.from_paths);
        all.extend(&self.from_path_events);
        all.extend(&self.from_remote_info);
        all.extend(&self.from_qnt_event);
        all.extend(&self.from_add_address_frames);
        all.extend(&self.from_direct_datagrams);
        all
    }
}

async fn run_round(case: Case, round: usize, trace: &TraceBuffer) -> Result<Observation> {
    let _ = trace.take();
    let (relay_server, relay_map, relay_url, ca, relay_addrs) = start_local_relay().await?;

    // P is a paired phone: its key is "in the list" of A. P itself never connects.
    let key_p = SecretKey::generate();
    let id_p = key_p.public();

    let filter_log = Arc::new(Mutex::new(FilterLog::default()));
    let hook_calls = Arc::new(AtomicUsize::new(0));
    let mut builder_a = local_builder(&relay_map, &ca)?;
    if matches!(case, Case::AfterHandshake | Case::RelayLies) {
        builder_a = builder_a.hooks(AllowOnlyAfterHandshake {
            allowed: id_p,
            calls: hook_calls.clone(),
        });
    }
    let ep_a = builder_a.bind().await?;
    check_loopback(&ep_a, "A")?;
    let id_a = ep_a.id();

    let mut builder_b = local_builder(&relay_map, &ca)?;
    if case == Case::FilterIgnoreClassicKx {
        let mut provider = (*iroh::tls::default_provider()).clone();
        provider
            .kx_groups
            .retain(|g| g.name() != rustls::NamedGroup::X25519MLKEM768);
        builder_b = builder_b.crypto_provider(Arc::new(provider));
    }
    let mut liar_tasks = Vec::new();
    if case == Case::RelayLies {
        let (forward, tasks) = liar::start(&relay_url, &ca, local_dns(), key_p, id_a).await?;
        liar_tasks = tasks;
        builder_b = builder_b
            .relay_mode(RelayMode::Disabled)
            .add_custom_transport(Arc::new(forward));
    }
    let ep_b = builder_b.bind().await?;
    check_loopback(&ep_b, "B")?;
    let id_b = ep_b.id();

    let mut router = Router::builder(ep_a.clone());
    if case != Case::AfterHandshake {
        let log = filter_log.clone();
        let lies = case == Case::RelayLies;
        let verdict_for_b = match case {
            Case::FilterIgnore | Case::FilterIgnoreClassicKx => IncomingFilterOutcome::Ignore,
            Case::FilterReject => IncomingFilterOutcome::Reject,
            _ => IncomingFilterOutcome::Accept,
        };
        router = router.incoming_filter(Arc::new(move |incoming: &Incoming| {
            let mut log = log.lock().unwrap_or_else(|p| p.into_inner());
            match incoming.remote_addr() {
                IncomingAddr::Relay { endpoint_id, .. } if lies && endpoint_id == id_p => {
                    // The rule of design 8.5: a key in the list passes the filter.
                    log.relay_from_listed += 1;
                    IncomingFilterOutcome::Accept
                }
                IncomingAddr::Relay { endpoint_id, .. } if endpoint_id == id_b => {
                    log.relay_from_b += 1;
                    // Can the filter read the ALPN before it decides (design 8.5 needs
                    // it for "aichatrooms/pair/1" while no code is alive)?
                    match incoming.decrypt().and_then(|d| d.alpns()) {
                        Some(alpns) => {
                            let names: Vec<String> = alpns
                                .filter_map(|a| a.ok())
                                .map(|a| String::from_utf8_lossy(&a).into_owned())
                                .collect();
                            if names.iter().any(|n| n.as_bytes() == ALPN) {
                                log.alpn_read += 1;
                            } else {
                                log.alpn_other.push(names.join(","));
                            }
                        }
                        None => log.alpn_none += 1,
                    }
                    verdict_for_b
                }
                IncomingAddr::Relay { .. } => {
                    log.relay_from_other += 1;
                    IncomingFilterOutcome::Ignore
                }
                IncomingAddr::Ip(addr) => {
                    // A direct packet: B knows a direct address of A. In the refusing
                    // cases this must not happen.
                    log.ip.push(addr);
                    verdict_for_b
                }
                // `IncomingAddr::Custom`, and each later kind: the enum is
                // `#[non_exhaustive]`, so the rule of 8.5 ignores what it does not know.
                _ => {
                    log.custom += 1;
                    IncomingFilterOutcome::Ignore
                }
            }
        }));
    }
    let router = router.accept(ALPN, Echo).spawn();

    // Both endpoints connect to the local relay before B dials.
    tokio::time::timeout(Duration::from_secs(10), ep_a.online())
        .await
        .context("A did not reach the local relay")?;
    if case != Case::RelayLies {
        tokio::time::timeout(Duration::from_secs(10), ep_b.online())
            .await
            .context("B did not reach the local relay")?;
    }

    // Wait until A knows its own direct address (from the bound socket).
    let a_direct: BTreeSet<SocketAddr> = {
        let mut watcher = ep_a.watch_addr();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let addr = watcher.get();
            let ips: BTreeSet<SocketAddr> = addr.ip_addrs().copied().collect();
            if !ips.is_empty() {
                break ips;
            }
            if tokio::time::timeout_at(deadline, watcher.updated())
                .await
                .is_err()
            {
                bail!("A has no direct address after 5 s");
            }
        }
    };
    for a in &a_direct {
        if !a.ip().is_loopback() {
            bail!("A has a non-loopback direct address: {a}");
        }
    }

    // B dials A with the endpoint ID and the relay URL only: no direct address. In the
    // case `relay-lies`, B dials the custom address that goes through the liar.
    let dial = if case == Case::RelayLies {
        EndpointAddr::from_parts(id_a, [TransportAddr::Custom(liar::addr_of_a())])
    } else {
        EndpointAddr::new(id_a).with_relay_url(relay_url.clone())
    };
    if dial.ip_addrs().next().is_some() {
        bail!("the dial address of B holds a direct address");
    }

    let mut obs = Observation {
        a_direct: a_direct.clone(),
        relay_addrs,
        ..Default::default()
    };
    let events: Arc<Mutex<Vec<PathEvent>>> = Default::default();
    let mut conn_keep = None;

    let poll_remote_info = |ep: Endpoint, out: Arc<Mutex<Vec<TransportAddr>>>| async move {
        loop {
            if let Some(info) = ep.remote_info(id_a).await {
                let mut out = out.lock().unwrap_or_else(|p| p.into_inner());
                for a in info.addrs() {
                    if !out.contains(a.addr()) {
                        out.push(a.addr().clone());
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let ri_seen: Arc<Mutex<Vec<TransportAddr>>> = Default::default();
    let ri_task = tokio::spawn(poll_remote_info(ep_b.clone(), ri_seen.clone()));

    match tokio::time::timeout(CONNECT_TIMEOUT, ep_b.connect(dial, ALPN)).await {
        Err(_) => obs.connect = format!("no answer within {CONNECT_TIMEOUT:?}"),
        Ok(Err(e)) => obs.connect = format!("error: {e}"),
        Ok(Ok(conn)) => {
            obs.connect = "connected".to_string();
            let ev = events.clone();
            let mut stream = conn.path_events();
            tokio::spawn(async move {
                while let Some(e) = stream.next().await {
                    ev.lock().unwrap_or_else(|p| p.into_inner()).push(e);
                }
            });
            conn_keep = Some(conn);
        }
    }

    // Watch for a while: holepunching runs after the handshake.
    let deadline = tokio::time::Instant::now() + OBSERVE;
    while tokio::time::Instant::now() < deadline {
        if let Some(conn) = &conn_keep {
            for p in conn.paths().iter() {
                if let TransportAddr::Ip(a) = p.remote_addr() {
                    obs.from_paths.insert(*a);
                }
            }
            if let Some(reason) = conn.close_reason() {
                obs.connect = format!("connected, then closed: {reason}");
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    ri_task.abort();

    for e in events.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        let (kind, addr) = match e {
            PathEvent::Opened { remote_addr, .. } => ("opened", Some(remote_addr)),
            PathEvent::Closed { remote_addr, .. } => ("closed", Some(remote_addr)),
            PathEvent::Selected { remote_addr, .. } => ("selected", Some(remote_addr)),
            _ => ("other", None),
        };
        if let Some(addr) = addr {
            if let TransportAddr::Ip(a) = addr {
                obs.from_path_events.insert(*a);
            }
            obs.path_events.push(format!("{kind} {}", describe(addr)));
        } else {
            obs.path_events.push(format!("{e:?}"));
        }
    }
    for a in ri_seen.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        if let TransportAddr::Ip(ip) = a {
            obs.from_remote_info.insert(*ip);
        }
        obs.remote_info.push(describe(a));
    }

    obs.a_send_relay = ep_a.metrics().socket.send_relay.get();
    obs.a_send_ipv4 = ep_a.metrics().socket.send_ipv4.get();
    obs.a_holepunch = ep_a.metrics().socket.holepunch_attempts.get();
    obs.b_recv_data_relay = ep_b.metrics().socket.recv_data_relay.get();
    obs.b_recv_data_ipv4 = ep_b.metrics().socket.recv_data_ipv4.get();
    obs.b_holepunch = ep_b.metrics().socket.holepunch_attempts.get();
    obs.hook_calls = hook_calls.load(Ordering::SeqCst);

    drop(conn_keep);
    router.shutdown().await.ok();
    ep_b.close().await;
    ep_a.close().await;
    for t in liar_tasks {
        t.abort();
    }
    drop(relay_server);
    tokio::time::sleep(Duration::from_millis(100)).await;

    obs.filter = std::mem::take(&mut *filter_log.lock().unwrap_or_else(|p| p.into_inner()));

    // The trace: find the lines of B and the lines that hold an address of A.
    let text = trace.take();
    let short_a = id_a.fmt_short().to_string();
    let short_b = id_b.fmt_short().to_string();
    let a_strings: Vec<String> = a_direct.iter().map(|a| a.to_string()).collect();
    let parse_after = |line: &str, marker: &str| -> Option<SocketAddr> {
        let start = line.find(marker)? + marker.len();
        let rest = &line[start..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ')' || c == ',')
            .unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    for line in text.lines() {
        let in_b =
            line.contains(&format!("id={short_b}")) || line.contains(&format!("me={short_b}"));
        let in_a = !in_b
            && (line.contains(&format!("id={short_a}")) || line.contains(&format!("me={short_a}")));
        let in_relay = !in_b
            && !in_a
            && (line.contains("quic-endpoint") || line.contains("iroh_relay::server"));
        let has_a_addr = a_strings.iter().any(|s| line.contains(s.as_str()));
        if in_b
            && line.contains("got frame ADD_IPV")
            && let Some(a) = parse_after(line, "addr: ")
        {
            obs.from_add_address_frames.insert(a);
        }
        if in_b
            && line.contains("datagram received src=Ip(")
            && let Some(a) = parse_after(line, "src=Ip(")
        {
            obs.from_direct_datagrams.insert(a);
        }
        if in_b
            && line.contains("iroh::_events::qnt::init")
            && let Some(start) = line.find("remote_candidates={")
        {
            let rest = &line[start + "remote_candidates={".len()..];
            let end = rest.find('}').unwrap_or(rest.len());
            for part in rest[..end].split(',') {
                if let Ok(a) = part.trim().parse::<SocketAddr>() {
                    obs.from_qnt_event.insert(a);
                }
            }
        }
        if has_a_addr && in_b {
            obs.b_trace_lines_with_a_addr += 1;
        } else if has_a_addr && in_relay {
            obs.relay_trace_lines_with_a_addr += 1;
        } else if has_a_addr && !in_a {
            obs.other_trace_lines_with_a_addr += 1;
            let scrubbed = line.replace(&short_a, "<A>").replace(&short_b, "<B>");
            println!("    other trace line with an address of A: {scrubbed}");
        }
    }

    // Keep the trace for a reader, with the IDs replaced by "A" and "B".
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/trace");
    std::fs::create_dir_all(&dir)?;
    let scrubbed = text
        .replace(&id_a.to_string(), "<A>")
        .replace(&id_b.to_string(), "<B>")
        .replace(&short_a, "<A>")
        .replace(&short_b, "<B>");
    let mut f = std::fs::File::create(dir.join(format!("{}-{round}.log", case.name())))?;
    f.write_all(scrubbed.as_bytes())?;

    // Only learned addresses of A count; A's own address list is the reference.
    for a in obs.seen().difference(&obs.a_direct) {
        let what = if obs.relay_addrs.contains(a) {
            "the local relay server"
        } else {
            "NOT A AND NOT THE RELAY"
        };
        println!("    B also saw {a}: {what}");
    }
    println!(
        "  round {round}: A has {} direct address(es) {:?}",
        a_direct.len(),
        a_direct
            .iter()
            .map(|a| format!("127.0.0.1:<port of A {}>", a.port()))
            .collect::<Vec<_>>()
    );
    Ok(obs)
}

fn print_observation(obs: &Observation) {
    // Count only the direct addresses of A. The relay addresses are printed above.
    let n = |s: &BTreeSet<SocketAddr>| s.intersection(&obs.a_direct).count();
    println!("    connect of B:                     {}", obs.connect);
    println!(
        "    filter of A saw:                  relay from B {}, relay as P (listed) {}, relay from other {}, direct {:?}, custom {}",
        obs.filter.relay_from_b,
        obs.filter.relay_from_listed,
        obs.filter.relay_from_other,
        obs.filter.ip,
        obs.filter.custom
    );
    println!(
        "    filter read the ALPN of B:        yes {}, none {}, other {:?}",
        obs.filter.alpn_read, obs.filter.alpn_none, obs.filter.alpn_other
    );
    println!("    after_handshake calls on A:       {}", obs.hook_calls);
    println!(
        "    A sent, bytes:                    relay {}, IPv4 {} (IPv4 holds the QAD with the relay; A holepunch rounds {})",
        obs.a_send_relay, obs.a_send_ipv4, obs.a_holepunch
    );
    println!(
        "    B got, bytes:                     relay {}, IPv4 {} (IPv4 holds the QAD with the relay; B holepunch rounds {})",
        obs.b_recv_data_relay, obs.b_recv_data_ipv4, obs.b_holepunch
    );
    println!(
        "    B, Connection::paths:             {} direct addr(s) of A",
        n(&obs.from_paths)
    );
    println!(
        "    B, Connection::path_events:       {} direct addr(s) of A; events {:?}",
        n(&obs.from_path_events),
        obs.path_events
    );
    println!(
        "    B, Endpoint::remote_info(A):      {} direct addr(s) of A; addrs {:?}",
        n(&obs.from_remote_info),
        obs.remote_info
    );
    println!(
        "    B, trace qnt::init candidates:    {} direct addr(s) of A",
        n(&obs.from_qnt_event)
    );
    println!(
        "    B, trace ADD_ADDRESS frames:      {} direct addr(s) of A",
        n(&obs.from_add_address_frames)
    );
    println!(
        "    B, trace direct datagrams from:   {} direct addr(s) of A",
        n(&obs.from_direct_datagrams)
    );
    println!(
        "    trace lines with an addr of A:    in B {}, in the relay server {}, other {}",
        obs.b_trace_lines_with_a_addr,
        obs.relay_trace_lines_with_a_addr,
        obs.other_trace_lines_with_a_addr
    );
    println!(
        "    => B LEARNED A DIRECT ADDRESS OF A: {}",
        if obs.learned().is_empty() && obs.b_trace_lines_with_a_addr == 0 {
            "no"
        } else {
            "YES"
        }
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let trace = TraceBuffer::default();
    let filter = EnvFilter::new("iroh=trace,noq=trace,noq_proto=trace,iroh_relay=debug");
    let subscriber = tracing_subscriber::registry().with(filter).with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(trace.clone()),
    );
    tracing::subscriber::set_global_default(subscriber)?;

    let mut args = std::env::args().skip(1).peekable();
    let rounds: usize = match args.peek().and_then(|a| a.parse().ok()) {
        Some(n) => {
            args.next();
            n
        }
        None => 3,
    };
    let cases: Vec<Case> = {
        let named: Vec<Case> = args.map(|a| Case::parse(&a)).collect::<Result<_>>()?;
        if named.is_empty() {
            Case::ALL.to_vec()
        } else {
            named
        }
    };

    println!("spike S0: iroh 1.7.0, rounds {rounds}, all sockets on 127.0.0.1, local relay only");
    let mut summary = Vec::new();
    for case in cases {
        println!("\ncase {}", case.name());
        let mut learned_rounds = 0;
        for round in 1..=rounds {
            let obs = run_round(case, round, &trace).await?;
            print_observation(&obs);
            if !obs.learned().is_empty() || obs.b_trace_lines_with_a_addr > 0 {
                learned_rounds += 1;
            }
        }
        summary.push((case, learned_rounds));
    }
    println!("\nsummary (rounds in which B learned a direct address of A):");
    for (case, n) in summary {
        println!("  {:<16} {n} of {rounds}", case.name());
    }
    Ok(())
}
