//! The endpoint of the computer, its own accept loop, the filter and the
//! counts (`docs/design-phone.md`, sections 7.1, 8.5 and 10).
//!
//! **The filter is only an early refusal, never the authorization.** It
//! decides by the endpoint ID that the relay put on the packets and by the
//! state of the pairing, before the TLS handshake. Spike S0 showed that an
//! `Incoming` that the loop ignores gets no packet, so a device that has no
//! key in the list and did not see the QR code of the current pairing
//! window learns no address of the computer. Each connection is then
//! allowed only by `Connection::remote_id()`, the key that the handshake
//! proved ([`Handler::connected`]), also when the filter accepted it: a
//! relay that lies can put a key of the list on the packets of another
//! device (spike case `relay-lies`).
//!
//! **The own accept loop.** The loop replaces `Router` of `iroh`, so that a
//! handshake that fails frees its slot ([`Slot`]), and it sets the ALPN list
//! of the endpoint itself. For each `Incoming` it gives one of the verdicts
//! of the spike: ignore (no packet), retry (only for a connection with no
//! relay whose address is not validated), or accept.
//!
//! **The counts** ([`Gate`]) count connections, not calls: the filter runs
//! once for each QUIC Initial datagram. The limits are the constants of this
//! module. The gate keeps no count for an `Incoming` that it ignores.
//!
//! No log line of this module has a full key: it shows the first 8
//! characters.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use aichatrooms_remote::wire::{IDLE_END, KEEP_ALIVE, MAX_BIDI_STREAMS, PAIR_ALPN, REMOTE_ALPN};
use futures::future::BoxFuture;
use iroh::endpoint::{
    Builder, Connection, Incoming, IncomingAddr, QuicTransportConfig, VarInt, presets,
};
use iroh::{Endpoint, PublicKey, RelayMap, RelayMode, RelayUrl, SecretKey};
use std::future::Future;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// A slot of a stranger ends at the key check, or after this time when the
/// handshake does not complete (section 8.5).
pub const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);

/// The window of each count of tries (section 8.5): one minute.
pub const COUNT_WINDOW: Duration = Duration::from_secs(60);

/// The most tries of strangers in [`COUNT_WINDOW`], in total (section 8.5).
pub const STRANGER_TRIES: usize = 20;

/// The most slots of strangers at the same time (section 8.5).
pub const STRANGER_SLOTS: usize = 4;

/// The most slots of one key in the list, for handshakes and the session
/// together (section 8.5).
pub const KEY_SLOTS: usize = 2;

/// The most tries from one validated source address in [`COUNT_WINDOW`]
/// (section 8.5).
pub const SOURCE_TRIES: usize = 5;

/// The most entries of the table of source addresses (section 8.5). When it
/// is full, the oldest entry goes.
pub const SOURCE_TABLE_MAX: usize = 256;

/// The time limits of the service. The app uses [`Limits::default`], which
/// holds the constants of the design; a test can make them shorter, so that
/// it does not wait 10 s or 5 minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// [`HANDSHAKE_LIMIT`].
    pub handshake: Duration,
    /// The life of a pairing code (`pairing::CODE_LIFE`, 5 minutes).
    pub code_life: Duration,
    /// The life of a phone with no confirmation
    /// (`pairing::UNCONFIRMED_LIFE`, 10 minutes).
    pub unconfirmed_life: Duration,
    /// From the start of a session to its first frame
    /// (`wire::HELLO_TO_WELCOME`, 10 s).
    pub hello: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshake: HANDSHAKE_LIMIT,
            code_life: aichatrooms_remote::pairing::CODE_LIFE,
            unconfirmed_life: aichatrooms_remote::pairing::UNCONFIRMED_LIFE,
            hello: aichatrooms_remote::wire::HELLO_TO_WELCOME,
        }
    }
}

// ---------------------------------------------------------------------------
// What the filter sees

/// What the loop knows of an `Incoming` before the handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Through a relay, with the endpoint ID that the relay saw. It is not
    /// proved.
    Relay(PublicKey),
    /// With no relay, from a source address.
    Ip { addr: SocketAddr, validated: bool },
    /// `IncomingAddr::Custom`, and each kind that a later `iroh` adds.
    Other,
}

/// What the loop sees of `incoming`.
pub fn seen_of(incoming: &Incoming) -> Seen {
    match incoming.remote_addr() {
        IncomingAddr::Relay { endpoint_id, .. } => Seen::Relay(endpoint_id),
        IncomingAddr::Ip(addr) => Seen::Ip {
            addr,
            validated: incoming.remote_addr_validated(),
        },
        // `IncomingAddr::Custom`, and each later kind: the enum is
        // `#[non_exhaustive]`, so the loop ignores what it does not know.
        _ => Seen::Other,
    }
}

/// The verdict of the gate for one `Incoming`.
#[derive(Debug)]
pub enum Verdict {
    /// No packet in answer, no count.
    Ignore,
    /// The device must answer from its source address. No count.
    Retry,
    /// The handshake runs, and holds the slot.
    Accept(Slot),
}

impl Verdict {
    /// The kind of the verdict, for the tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ignore => "ignore",
            Self::Retry => "retry",
            Self::Accept(slot) => match slot.kind {
                SlotKind::Stranger { .. } => "accept-stranger",
                SlotKind::Key(_) => "accept-key",
                SlotKind::Ended => "accept-ended",
            },
        }
    }
}

// ---------------------------------------------------------------------------
// The counts

#[derive(Debug, Default)]
struct GateState {
    tries: VecDeque<Instant>,
    stranger_slots: usize,
    /// The slots of each key in the list: at most [`KEY_SLOTS`] holders.
    key_slots: HashMap<[u8; 32], Vec<Holder>>,
    /// The ID of the next slot.
    next_slot: u64,
    sources: HashMap<IpAddr, VecDeque<Instant>>,
    ignored: u64,
    retried: u64,
    accepted: u64,
    /// The handshakes that run in the loop now.
    handshakes: usize,
}

impl GateState {
    fn forget_old(&mut self, now: Instant) {
        let old = |at: &Instant| now.saturating_duration_since(*at) >= COUNT_WINDOW;
        while self.tries.front().is_some_and(old) {
            self.tries.pop_front();
        }
        self.sources.retain(|_, tries| {
            while tries.front().is_some_and(old) {
                tries.pop_front();
            }
            !tries.is_empty()
        });
    }

    fn stranger_room(&self) -> bool {
        self.tries.len() < STRANGER_TRIES && self.stranger_slots < STRANGER_SLOTS
    }

    fn new_slot(&mut self) -> u64 {
        self.next_slot = self.next_slot.wrapping_add(1);
        self.next_slot
    }

    /// Takes a slot of `key` for the holder `id`; `false` when the key has
    /// [`KEY_SLOTS`] already.
    fn take_key(&mut self, key: &[u8; 32], id: u64, taken: &Arc<Taken>) -> bool {
        let holders = self.key_slots.entry(*key).or_default();
        if holders.len() >= KEY_SLOTS {
            return false;
        }
        holders.push(Holder {
            id,
            taken: Arc::clone(taken),
        });
        true
    }

    /// The slot `id` of `key` ends. A slot that a newer connection took over
    /// is not there any more: then nothing changes.
    fn release_key(&mut self, key: &[u8; 32], id: u64) {
        if let Some(holders) = self.key_slots.get_mut(key) {
            holders.retain(|holder| holder.id != id);
            if holders.is_empty() {
                self.key_slots.remove(key);
            }
        }
    }

    fn holds(&self, key: &[u8; 32], id: u64) -> bool {
        self.key_slots
            .get(key)
            .is_some_and(|holders| holders.iter().any(|holder| holder.id == id))
    }

    /// Each slot of `key` goes, for the take-over of issue #638. The caller
    /// ends the holders after it let go of the lock.
    fn take_over(&mut self, key: &[u8; 32]) -> Vec<Arc<Taken>> {
        self.key_slots
            .remove(key)
            .unwrap_or_default()
            .into_iter()
            .map(|holder| holder.taken)
            .collect()
    }

    /// Gives back one try of a stranger at `at`, and one try of `source` at
    /// `at` (section 8.5): only for a connection whose key check proved a
    /// key in the list. An entry that the window forgot is not there; then
    /// nothing changes.
    fn give_back(&mut self, at: Instant, source: Option<IpAddr>) {
        if let Some(index) = self.tries.iter().position(|seen| *seen == at) {
            self.tries.remove(index);
        }
        let Some(ip) = source else {
            return;
        };
        if let Some(tries) = self.sources.get_mut(&ip) {
            if let Some(index) = tries.iter().position(|seen| *seen == at) {
                tries.remove(index);
            }
            if tries.is_empty() {
                self.sources.remove(&ip);
            }
        }
    }

    fn count_source(&mut self, ip: IpAddr, now: Instant) -> bool {
        if let Some(tries) = self.sources.get(&ip) {
            if tries.len() >= SOURCE_TRIES {
                return false;
            }
        } else if self.sources.len() >= SOURCE_TABLE_MAX {
            // The oldest entry goes: the one with the oldest last try.
            let oldest = self
                .sources
                .iter()
                .min_by_key(|(_, tries)| tries.back().copied())
                .map(|(ip, _)| *ip);
            if let Some(oldest) = oldest {
                self.sources.remove(&oldest);
            }
        }
        self.sources.entry(ip).or_default().push_back(now);
        true
    }
}

/// The counts of section 8.5, shared by the loop and the slots.
#[derive(Clone, Debug, Default)]
pub struct Gate(Arc<Mutex<GateState>>);

/// The counts now, for the tests and the log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateCounts {
    pub stranger_tries: usize,
    pub stranger_slots: usize,
    /// The slots of each key in the list, by its short key.
    pub key_slots: Vec<(String, usize)>,
    pub sources: usize,
    /// Each `Incoming` on which the loop called `ignore()`: no packet goes
    /// back.
    pub ignored: u64,
    /// Each `Incoming` on which the loop called `retry()`.
    pub retried: u64,
    /// Each `Incoming` on which the loop called `accept()`.
    pub accepted: u64,
    /// The handshakes that run in the loop now: from `accept()` to the end
    /// of the handshake, its time limit, or a take-over of its slot.
    pub handshakes: usize,
}

/// One handshake that runs in the loop, for [`GateCounts::handshakes`]. The
/// count goes down when it drops.
struct Handshaking(Gate);

impl Handshaking {
    fn start(gate: &Gate) -> Self {
        let mut state = gate.lock();
        state.handshakes = state.handshakes.saturating_add(1);
        drop(state);
        Self(gate.clone())
    }
}

impl Drop for Handshaking {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.handshakes = state.handshakes.saturating_sub(1);
    }
}

/// What the loop did with an `Incoming`, for [`GateCounts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Ignored,
    Retried,
    Accepted,
}

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The verdict for an `Incoming` that the loop saw as `seen` at `now`.
    /// `listed` tells if a key is in the list of phones; `pairing` is the
    /// public pairing key of the current pairing window.
    pub fn decide(
        &self,
        seen: &Seen,
        listed: &dyn Fn(&PublicKey) -> bool,
        pairing: Option<&PublicKey>,
        now: Instant,
    ) -> Verdict {
        let mut state = self.lock();
        state.forget_old(now);
        match seen {
            Seen::Relay(key) if listed(key) => {
                let id = state.new_slot();
                let taken = Arc::new(Taken::default());
                if state.take_key(key.as_bytes(), id, &taken) {
                    Verdict::Accept(Slot {
                        gate: self.clone(),
                        kind: SlotKind::Key(*key.as_bytes()),
                        id,
                        taken,
                    })
                } else {
                    Verdict::Ignore
                }
            }
            Seen::Relay(key) if pairing == Some(key) => {
                if state.stranger_room() {
                    state.tries.push_back(now);
                    state.stranger_slots += 1;
                    let id = state.new_slot();
                    Verdict::Accept(self.slot(
                        SlotKind::Stranger {
                            at: now,
                            source: None,
                        },
                        id,
                    ))
                } else {
                    Verdict::Ignore
                }
            }
            Seen::Ip {
                validated: false, ..
            } => Verdict::Retry,
            Seen::Ip {
                addr,
                validated: true,
            } => {
                if state.stranger_room() && state.count_source(addr.ip(), now) {
                    state.tries.push_back(now);
                    state.stranger_slots += 1;
                    let id = state.new_slot();
                    Verdict::Accept(self.slot(
                        SlotKind::Stranger {
                            at: now,
                            source: Some(addr.ip()),
                        },
                        id,
                    ))
                } else {
                    Verdict::Ignore
                }
            }
            Seen::Relay(_) | Seen::Other => Verdict::Ignore,
        }
    }

    /// Counts what the loop did with an `Incoming` (not what `decide`
    /// said), so that a test sees the action itself.
    pub fn note(&self, action: Action) {
        let mut state = self.lock();
        let count = match action {
            Action::Ignored => &mut state.ignored,
            Action::Retried => &mut state.retried,
            Action::Accepted => &mut state.accepted,
        };
        *count = count.saturating_add(1);
    }

    fn slot(&self, kind: SlotKind, id: u64) -> Slot {
        Slot {
            gate: self.clone(),
            kind,
            id,
            taken: Arc::new(Taken::default()),
        }
    }

    /// The counts now.
    pub fn counts(&self, now: Instant) -> GateCounts {
        let mut state = self.lock();
        state.forget_old(now);
        let mut key_slots: Vec<(String, usize)> = state
            .key_slots
            .iter()
            .map(|(key, holders)| (aichatrooms_remote::pairing::short_key(key), holders.len()))
            .collect();
        key_slots.sort();
        GateCounts {
            stranger_tries: state.tries.len(),
            stranger_slots: state.stranger_slots,
            key_slots,
            sources: state.sources.len(),
            ignored: state.ignored,
            retried: state.retried,
            accepted: state.accepted,
            handshakes: state.handshakes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    /// A slot of a stranger: the time of its try, and its source address
    /// for a connection with no relay.
    Stranger {
        at: Instant,
        source: Option<IpAddr>,
    },
    Key([u8; 32]),
    Ended,
}

/// What a take-over does to the connection that holds a slot (issue #638):
/// in the app, a close with `Replaced`.
pub type OnTakeOver = Box<dyn FnOnce() + Send>;

/// The end of one slot by a take-over: the flag that the handshake task
/// watches, and what ends the connection after its key check.
struct Taken {
    flag: watch::Sender<bool>,
    end: Mutex<Option<OnTakeOver>>,
}

impl Default for Taken {
    fn default() -> Self {
        Self {
            flag: watch::channel(false).0,
            end: Mutex::new(None),
        }
    }
}

impl std::fmt::Debug for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Taken")
            .field("flag", &*self.flag.borrow())
            .finish_non_exhaustive()
    }
}

impl Taken {
    fn set_end(&self, end: OnTakeOver) {
        *self.end.lock().unwrap_or_else(PoisonError::into_inner) = Some(end);
    }

    /// Ends the holder: the flag for a handshake, the close for a
    /// connection. Call it with no lock of the gate.
    fn end_now(&self) {
        self.flag.send_replace(true);
        let end = self
            .end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(end) = end {
            end();
        }
    }
}

/// One holder of a slot of a key.
#[derive(Debug)]
struct Holder {
    id: u64,
    taken: Arc<Taken>,
}

/// One slot of the gate. It ends when it drops.
#[derive(Debug)]
pub struct Slot {
    gate: Gate,
    kind: SlotKind,
    id: u64,
    taken: Arc<Taken>,
}

impl Slot {
    /// The key check proved `key`, a key in the list: the connection moves
    /// to a slot of that key (section 8.5). The slot of the stranger ends.
    ///
    /// A slot of a stranger also gives back its try of a stranger and its
    /// try of the source address: the connection is a paired phone, not a
    /// stranger. Call this only after the handshake proved `key` and the
    /// list holds it. A connection that never gets here (a failed or
    /// stalled handshake, a key that is not in the list, a pairing session)
    /// keeps its tries.
    ///
    /// **The take-over (issue #638).** When `key` has [`KEY_SLOTS`] already,
    /// this connection takes over each slot of `key`: each holder ends (a
    /// handshake drops, a connection gets its `on_take_over`), and this
    /// connection takes a slot. Only the key that the handshake proved
    /// counts, never the key that a relay put on the packets. `on_take_over`
    /// is what a later take-over does to this connection.
    ///
    /// `None` only when a newer connection of `key` took over this slot
    /// before this key check: this connection then takes no slot, and the
    /// caller closes it as replaced.
    pub fn into_key(mut self, key: &PublicKey, on_take_over: OnTakeOver) -> Option<Slot> {
        let bytes = *key.as_bytes();
        let mut state = self.gate.lock();
        if self.kind == SlotKind::Key(bytes) {
            if !state.holds(&bytes, self.id) {
                self.kind = SlotKind::Ended;
                return None;
            }
            self.taken.set_end(on_take_over);
            drop(state);
            return Some(self);
        }
        if let SlotKind::Stranger { at, source } = self.kind {
            state.give_back(at, source);
        }
        Self::release(&mut state, self.kind, self.id);
        self.kind = SlotKind::Ended;
        let mut ended = Vec::new();
        if !state.take_key(&bytes, self.id, &self.taken) {
            ended = state.take_over(&bytes);
            if !state.take_key(&bytes, self.id, &self.taken) {
                // Not reached: the take-over emptied the slots of the key.
                drop(state);
                for holder in ended {
                    holder.end_now();
                }
                return None;
            }
        }
        self.kind = SlotKind::Key(bytes);
        self.taken.set_end(on_take_over);
        drop(state);
        for holder in ended {
            holder.end_now();
        }
        Some(self)
    }

    /// A future that ends when a newer connection of the same key took over
    /// this slot (issue #638). It never ends for a slot of a stranger.
    pub fn taken_over(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut flag = self.taken.flag.subscribe();
        async move {
            if flag.wait_for(|taken| *taken).await.is_err() {
                // The slot dropped: nothing to end.
                std::future::pending::<()>().await;
            }
        }
    }

    /// A newer connection of the same key took over this slot.
    pub fn is_taken_over(&self) -> bool {
        *self.taken.flag.borrow()
    }

    fn release(state: &mut GateState, kind: SlotKind, id: u64) {
        match kind {
            SlotKind::Stranger { .. } => {
                state.stranger_slots = state.stranger_slots.saturating_sub(1)
            }
            SlotKind::Key(key) => state.release_key(&key, id),
            SlotKind::Ended => {}
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        Self::release(&mut state, self.kind, self.id);
        self.kind = SlotKind::Ended;
    }
}

// ---------------------------------------------------------------------------
// The network settings

type MakeBuilder = dyn Fn(Option<&RelayUrl>) -> Builder + Send + Sync;

/// How the service builds its endpoint. The app uses [`NetConfig::public`];
/// a test uses an endpoint on 127.0.0.1 with no relay and no lookup.
#[derive(Clone)]
pub struct NetConfig {
    make: Arc<MakeBuilder>,
    public: bool,
}

impl std::fmt::Debug for NetConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetConfig")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl NetConfig {
    /// The app (section 10): the public relays of the `iroh` preset, or the
    /// own relay of the user, and the lookup service of the preset, also
    /// with an own relay (section 19.3). The record that the computer
    /// publishes holds its relay URL only, never its IP addresses
    /// (`AddrFilter::relay_only`). But each publish is a direct HTTPS
    /// request of the computer, at each change and every 5 minutes while
    /// remote access is on, so the service sees the IP address of the
    /// computer and when remote access is on.
    pub fn public() -> Self {
        Self {
            make: Arc::new(|own_relay: Option<&RelayUrl>| {
                let builder = Endpoint::builder(presets::N0)
                    .addr_filter(iroh::address_lookup::AddrFilter::relay_only());
                match own_relay {
                    Some(url) => builder.relay_mode(RelayMode::Custom(RelayMap::from(url.clone()))),
                    None => builder,
                }
            }),
            public: true,
        }
    }

    /// `true` for the app, `false` for a test endpoint.
    pub fn is_public(&self) -> bool {
        self.public
    }
}

#[cfg(any(test, feature = "test-support"))]
impl NetConfig {
    /// A test: 127.0.0.1 only, no relay, no lookup, no public service.
    pub fn loopback() -> Self {
        Self::custom(Arc::new(|_| loopback_builder()))
    }

    /// A test with its own builder (for example a relay on 127.0.0.1).
    pub fn custom(make: Arc<MakeBuilder>) -> Self {
        Self {
            make,
            public: false,
        }
    }
}

/// A builder for a test: 127.0.0.1 only, no relay, no lookup.
#[cfg(any(test, feature = "test-support"))]
pub fn loopback_builder() -> Builder {
    let builder = Endpoint::builder(presets::Minimal)
        .clear_address_lookup()
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports();
    match builder.bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)) {
        Ok(builder) => builder,
        // The address is valid; keep a builder with no IP transport.
        Err(_) => Endpoint::builder(presets::Minimal)
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports(),
    }
}

/// The QUIC settings of the computer (sections 6.1 and 7.4): a keep-alive
/// each 5 s, the end after 20 s with no traffic, at most 33 bidirectional
/// streams from a phone, and no unidirectional stream from a phone.
pub fn transport() -> QuicTransportConfig {
    let builder = QuicTransportConfig::builder()
        .keep_alive_interval(KEEP_ALIVE)
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_BIDI_STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(0));
    match iroh::endpoint::IdleTimeout::try_from(IDLE_END) {
        Ok(idle) => builder.max_idle_timeout(Some(idle)),
        Err(_) => builder,
    }
    .build()
}

/// Binds the endpoint of the computer with its device key.
///
/// # Errors
///
/// A text for the log when the endpoint does not bind.
pub async fn bind(
    net: &NetConfig,
    own_relay: Option<&RelayUrl>,
    key: SecretKey,
) -> Result<Endpoint, String> {
    (net.make)(own_relay)
        .secret_key(key)
        .alpns(vec![PAIR_ALPN.to_vec(), REMOTE_ALPN.to_vec()])
        .transport_config(transport())
        .bind()
        .await
        .map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------
// The accept loop

/// What the accept loop asks the service.
pub trait Handler: Send + Sync + 'static {
    /// `key` is in the list of phones.
    fn is_listed(&self, key: &PublicKey) -> bool;

    /// The public pairing key of the current pairing window.
    fn pairing_key(&self) -> Option<PublicKey>;

    /// A connection completed its handshake. `remote_id()` is the key that
    /// the handshake proved: the handler decides by it alone, and drops or
    /// moves the slot at its key check.
    fn connected(self: Arc<Self>, connection: Connection, slot: Slot) -> BoxFuture<'static, ()>;
}

/// The accept loop on `endpoint`, in place of `Router`. It ends when the
/// endpoint closes; each task of a connection ends with it (the `JoinSet`
/// aborts them when it drops).
pub async fn accept_loop(
    endpoint: Endpoint,
    gate: Gate,
    handler: Arc<dyn Handler>,
    limit: Duration,
) {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let seen = seen_of(&incoming);
                let pairing = handler.pairing_key();
                let listed = |key: &PublicKey| handler.is_listed(key);
                let now = tokio::time::Instant::now().into_std();
                match gate.decide(&seen, &listed, pairing.as_ref(), now) {
                    Verdict::Ignore => {
                        incoming.ignore();
                        gate.note(Action::Ignored);
                    }
                    Verdict::Retry => match incoming.retry() {
                        Ok(()) => gate.note(Action::Retried),
                        Err(error) => {
                            error.into_incoming().ignore();
                            gate.note(Action::Ignored);
                        }
                    },
                    Verdict::Accept(slot) => match incoming.accept() {
                        Ok(accepting) => {
                            gate.note(Action::Accepted);
                            let handler = Arc::clone(&handler);
                            let taken_over = slot.taken_over();
                            let running = Handshaking::start(&gate);
                            tasks.spawn(async move {
                                // The slot drops with a handshake that fails or
                                // does not complete in time, and the handshake
                                // drops when a newer connection of its key took
                                // its slot over (issue #638).
                                let handshake = tokio::select! {
                                    handshake = tokio::time::timeout(limit, accepting) => Some(handshake),
                                    () = taken_over => None,
                                };
                                drop(running);
                                if let Some(Ok(Ok(connection))) = handshake {
                                    handler.connected(connection, slot).await;
                                }
                            });
                        }
                        Err(error) => tracing::debug!(%error, "an incoming connection did not start"),
                    },
                }
            }
        }
    }
    tasks.abort_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> PublicKey {
        SecretKey::from_bytes(&[seed; 32]).public()
    }

    fn ip(last: u8, validated: bool) -> Seen {
        Seen::Ip {
            addr: SocketAddr::from(([10, 0, 0, last], 4000)),
            validated,
        }
    }

    #[test]
    fn the_limits_of_section_8_5_are_these() {
        assert_eq!(HANDSHAKE_LIMIT, Duration::from_secs(10));
        assert_eq!(COUNT_WINDOW, Duration::from_secs(60));
        assert_eq!(STRANGER_TRIES, 20);
        assert_eq!(STRANGER_SLOTS, 4);
        assert_eq!(KEY_SLOTS, 2);
        assert_eq!(SOURCE_TRIES, 5);
        assert_eq!(SOURCE_TABLE_MAX, 256);
        let limits = Limits::default();
        assert_eq!(limits.handshake, HANDSHAKE_LIMIT);
        assert_eq!(limits.code_life, Duration::from_secs(5 * 60));
        assert_eq!(limits.unconfirmed_life, Duration::from_secs(10 * 60));
        assert_eq!(limits.hello, Duration::from_secs(10));
    }

    #[test]
    fn an_unknown_key_and_another_kind_are_ignored_with_no_count() {
        let gate = Gate::new();
        let now = Instant::now();
        let none = |_: &PublicKey| false;
        let pairing = key(9);
        for seen in [Seen::Relay(key(1)), Seen::Other] {
            for window in [None, Some(&pairing)] {
                assert_eq!(gate.decide(&seen, &none, window, now).name(), "ignore");
            }
        }
        let counts = gate.counts(now);
        assert_eq!((counts.stranger_tries, counts.stranger_slots), (0, 0));
        // `decide` counts no action: the loop does (`Gate::note`).
        assert_eq!((counts.ignored, counts.retried, counts.accepted), (0, 0, 0));
        gate.note(Action::Ignored);
        gate.note(Action::Retried);
        gate.note(Action::Accepted);
        let counts = gate.counts(now);
        assert_eq!((counts.ignored, counts.retried, counts.accepted), (1, 1, 1));
    }

    #[test]
    fn the_pairing_key_passes_only_in_its_window() {
        let gate = Gate::new();
        let now = Instant::now();
        let none = |_: &PublicKey| false;
        let pairing = key(9);
        assert_eq!(
            gate.decide(&Seen::Relay(pairing), &none, None, now).name(),
            "ignore"
        );
        let verdict = gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), now);
        assert_eq!(verdict.name(), "accept-stranger");
        assert_eq!(gate.counts(now).stranger_slots, 1);
        drop(verdict);
        assert_eq!(gate.counts(now).stranger_slots, 0);
        assert_eq!(gate.counts(now).stranger_tries, 1);
    }

    #[test]
    fn a_connection_with_no_relay_must_be_validated_first() {
        let gate = Gate::new();
        let now = Instant::now();
        let none = |_: &PublicKey| false;
        assert_eq!(gate.decide(&ip(1, false), &none, None, now).name(), "retry");
        assert_eq!(gate.counts(now).stranger_tries, 0);
        let slot = gate.decide(&ip(1, true), &none, None, now);
        assert_eq!(slot.name(), "accept-stranger");
        assert_eq!(gate.counts(now).sources, 1);
    }

    #[test]
    fn strangers_have_four_slots_and_twenty_tries_in_a_minute() {
        let gate = Gate::new();
        let start = Instant::now();
        let none = |_: &PublicKey| false;
        let pairing = key(9);
        let mut held = Vec::new();
        for _ in 0..STRANGER_SLOTS {
            held.push(gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), start));
        }
        assert_eq!(
            gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), start)
                .name(),
            "ignore"
        );
        held.clear();
        // 4 tries so far; 16 more fit in the minute.
        for _ in 4..STRANGER_TRIES {
            let slot = gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), start);
            assert_eq!(slot.name(), "accept-stranger");
        }
        assert_eq!(
            gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), start)
                .name(),
            "ignore"
        );
        // After the minute, the tries are free again.
        let later = start + COUNT_WINDOW;
        assert_eq!(
            gate.decide(&Seen::Relay(pairing), &none, Some(&pairing), later)
                .name(),
            "accept-stranger"
        );
    }

    #[test]
    fn one_source_address_has_five_tries_in_a_minute() {
        let gate = Gate::new();
        let now = Instant::now();
        let none = |_: &PublicKey| false;
        for _ in 0..SOURCE_TRIES {
            assert_eq!(
                gate.decide(&ip(1, true), &none, None, now).name(),
                "accept-stranger"
            );
        }
        assert_eq!(gate.decide(&ip(1, true), &none, None, now).name(), "ignore");
        // Another address still has its tries.
        assert_eq!(
            gate.decide(&ip(2, true), &none, None, now).name(),
            "accept-stranger"
        );
    }

    #[test]
    fn the_table_of_source_addresses_keeps_256_entries() {
        let gate = Gate::new();
        let start = Instant::now();
        let none = |_: &PublicKey| false;
        let mut state = gate.lock();
        for n in 0..SOURCE_TABLE_MAX + 10 {
            let at = start + Duration::from_millis(n as u64);
            let ip = IpAddr::from([10, 1, (n / 256) as u8, (n % 256) as u8]);
            assert!(state.count_source(ip, at));
        }
        assert_eq!(state.sources.len(), SOURCE_TABLE_MAX);
        // The oldest entries went first.
        assert!(!state.sources.contains_key(&IpAddr::from([10, 1, 0, 0])));
        drop(state);
        let _ = gate.decide(&ip(1, true), &none, None, start);
    }

    #[test]
    fn a_key_in_the_list_has_two_slots_and_counts_no_try() {
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        let listed = move |k: &PublicKey| *k == phone;
        let first = gate.decide(&Seen::Relay(phone), &listed, None, now);
        let second = gate.decide(&Seen::Relay(phone), &listed, None, now);
        assert_eq!(first.name(), "accept-key");
        assert_eq!(second.name(), "accept-key");
        assert_eq!(
            gate.decide(&Seen::Relay(phone), &listed, None, now).name(),
            "ignore"
        );
        assert_eq!(gate.counts(now).stranger_tries, 0);
        drop(first);
        assert_eq!(
            gate.decide(&Seen::Relay(phone), &listed, None, now).name(),
            "accept-key"
        );
    }

    #[test]
    fn a_stranger_that_proves_a_key_in_the_list_moves_to_a_slot_of_that_key() {
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        let none = |_: &PublicKey| false;
        let Verdict::Accept(slot) = gate.decide(&ip(1, true), &none, None, now) else {
            panic!("accepted");
        };
        let slot = slot.into_key(&phone, noop()).unwrap();
        let counts = gate.counts(now);
        assert_eq!(counts.stranger_slots, 0);
        assert_eq!(
            counts.key_slots,
            vec![(aichatrooms_remote::pairing::short_key(phone.as_bytes()), 1)]
        );
        // A third connection of the same key takes over the two slots
        // (issue #638), and the stranger slot ends.
        let listed = move |k: &PublicKey| *k == phone;
        let second = gate.decide(&Seen::Relay(phone), &listed, None, now);
        let Verdict::Accept(second) = second else {
            panic!("accepted");
        };
        let Verdict::Accept(third) = gate.decide(&ip(2, true), &none, None, now) else {
            panic!("accepted");
        };
        let third = third.into_key(&phone, noop()).unwrap();
        assert!(slot.is_taken_over() && second.is_taken_over());
        assert!(!third.is_taken_over());
        let counts = gate.counts(now);
        assert_eq!(counts.stranger_slots, 0);
        assert_eq!(
            counts.key_slots,
            vec![(aichatrooms_remote::pairing::short_key(phone.as_bytes()), 1)]
        );
        // The slots that were taken over free nothing when they end.
        drop(slot);
        drop(second);
        assert_eq!(gate.counts(now).key_slots.len(), 1);
        drop(third);
        assert!(gate.counts(now).key_slots.is_empty());
    }

    #[test]
    fn a_slot_of_one_key_that_proves_another_key_moves() {
        let gate = Gate::new();
        let now = Instant::now();
        let p = key(1);
        let q = key(2);
        let listed = move |k: &PublicKey| *k == p || *k == q;
        let Verdict::Accept(slot) = gate.decide(&Seen::Relay(p), &listed, None, now) else {
            panic!("accepted");
        };
        let slot = slot.into_key(&q, noop()).unwrap();
        let counts = gate.counts(now);
        assert_eq!(
            counts.key_slots,
            vec![(aichatrooms_remote::pairing::short_key(q.as_bytes()), 1)]
        );
        drop(slot);
        assert!(gate.counts(now).key_slots.is_empty());
    }

    /// Accepts one connection with no relay from `seen` at `at`.
    fn accept(gate: &Gate, seen: &Seen, at: Instant) -> Slot {
        let none = |_: &PublicKey| false;
        match gate.decide(seen, &none, None, at) {
            Verdict::Accept(slot) => slot,
            other => panic!("not accepted: {}", other.name()),
        }
    }

    #[test]
    fn a_paired_phone_with_no_relay_gets_its_tries_back_at_the_key_check() {
        // Issue #628: 7 connections in a minute from one address, each one
        // proves a key in the list.
        let gate = Gate::new();
        let start = Instant::now();
        let phone = key(1);
        for n in 0..7u64 {
            let at = start + Duration::from_secs(n);
            let slot = accept(&gate, &ip(1, true), at);
            assert_eq!(gate.counts(at).stranger_tries, 1);
            let slot = slot.into_key(&phone, noop()).unwrap();
            let counts = gate.counts(at);
            assert_eq!((counts.stranger_tries, counts.sources), (0, 0), "{n}");
            drop(slot);
        }
        // A third connection of the key takes over, and its tries come back
        // too.
        let listed = move |k: &PublicKey| *k == phone;
        let _first = gate.decide(&Seen::Relay(phone), &listed, None, start);
        let _second = gate.decide(&Seen::Relay(phone), &listed, None, start);
        let third = accept(&gate, &ip(1, true), start);
        assert!(third.into_key(&phone, noop()).is_some());
        assert_eq!(gate.counts(start).stranger_tries, 0);
    }

    #[test]
    fn a_stranger_keeps_its_tries_also_next_to_a_paired_phone_at_its_address() {
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        for n in 0..SOURCE_TRIES {
            // The handshake of the stranger fails, or proves a key that is
            // not in the list: the slot drops with no key check.
            drop(accept(&gate, &ip(1, true), now));
            if n + 1 < SOURCE_TRIES {
                // A paired phone from the same address between them.
                drop(accept(&gate, &ip(1, true), now).into_key(&phone, noop()));
            }
        }
        let none = |_: &PublicKey| false;
        assert_eq!(gate.decide(&ip(1, true), &none, None, now).name(), "ignore");
        assert_eq!(gate.counts(now).stranger_tries, SOURCE_TRIES);
        // The give-back takes only the try of its own connection.
        let later = now + Duration::from_secs(1);
        let slot = accept(&gate, &ip(2, true), later);
        drop(slot.into_key(&phone, noop()));
        assert_eq!(gate.counts(later).stranger_tries, SOURCE_TRIES);
        // A paired phone that is behind an address whose tries are used up
        // is also ignored: the loop cannot see its key before the handshake.
        assert_eq!(
            gate.decide(&ip(1, true), &none, None, later).name(),
            "ignore"
        );
    }

    #[test]
    fn a_try_that_the_window_forgot_is_not_given_back_twice() {
        let gate = Gate::new();
        let start = Instant::now();
        let slot = accept(&gate, &ip(1, true), start);
        let later = start + COUNT_WINDOW;
        let _other = accept(&gate, &ip(1, true), later);
        assert_eq!(gate.counts(later).stranger_tries, 1);
        drop(slot.into_key(&key(1), noop()));
        assert_eq!(gate.counts(later).stranger_tries, 1, "the later try stays");
    }

    /// An `on_take_over` that does nothing.
    fn noop() -> OnTakeOver {
        Box::new(|| {})
    }

    /// An `on_take_over` that counts its calls in `count`.
    fn counted(count: &Arc<std::sync::atomic::AtomicUsize>) -> OnTakeOver {
        let count = Arc::clone(count);
        Box::new(move || {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    }

    fn key_slots(gate: &Gate, now: Instant, key: &PublicKey) -> usize {
        let short = aichatrooms_remote::pairing::short_key(key.as_bytes());
        gate.counts(now)
            .key_slots
            .into_iter()
            .find(|(k, _)| *k == short)
            .map_or(0, |(_, n)| n)
    }

    #[test]
    fn a_proved_key_with_no_free_slot_takes_over_its_session_and_its_handshake() {
        // Issue #638: the old session (a connection after its key check) and
        // a handshake through the relay that did not end hold both slots.
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        let listed = move |k: &PublicKey| *k == phone;
        let closes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let session = accept(&gate, &ip(1, true), now)
            .into_key(&phone, counted(&closes))
            .unwrap();
        let Verdict::Accept(handshake) = gate.decide(&Seen::Relay(phone), &listed, None, now)
        else {
            panic!("accepted");
        };
        assert_eq!(key_slots(&gate, now, &phone), 2);
        let new = accept(&gate, &ip(1, true), now)
            .into_key(&phone, noop())
            .expect("the new connection takes over");
        // The session got its close, the handshake its flag; the key holds
        // one slot: the take-over adds none.
        assert_eq!(closes.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(session.is_taken_over() && handshake.is_taken_over());
        assert_eq!(key_slots(&gate, now, &phone), 1);
        // The handshake completes later: its key check gives no slot, and
        // it does not take the slot of the new connection over.
        assert!(handshake.into_key(&phone, noop()).is_none());
        assert!(!new.is_taken_over());
        assert_eq!(key_slots(&gate, now, &phone), 1);
        drop(session);
        assert_eq!(key_slots(&gate, now, &phone), 1);
        // The take-over gave no try to anybody: the only tries that came
        // back are the ones of the two connections that proved the key.
        assert_eq!(gate.counts(now).stranger_tries, 0);
        drop(new);
        assert_eq!(key_slots(&gate, now, &phone), 0);
    }

    #[test]
    fn with_a_free_slot_nothing_is_taken_over() {
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        let closes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let old = accept(&gate, &ip(1, true), now)
            .into_key(&phone, counted(&closes))
            .unwrap();
        let new = accept(&gate, &ip(1, true), now)
            .into_key(&phone, noop())
            .unwrap();
        // The replace of section 10 after the Hello does the rest.
        assert_eq!(closes.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!old.is_taken_over() && !new.is_taken_over());
        assert_eq!(key_slots(&gate, now, &phone), 2);
    }

    #[test]
    fn the_take_over_goes_only_by_the_proved_key() {
        // A relay that lies puts the key P on the packets of a device that
        // proves Q, and P has both slots. The take-over ends the slots of Q,
        // the proved key, never those of P.
        let gate = Gate::new();
        let now = Instant::now();
        let p = key(1);
        let q = key(2);
        let listed = move |k: &PublicKey| *k == p || *k == q;
        let closes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let p_session = accept(&gate, &ip(1, true), now)
            .into_key(&p, counted(&closes))
            .unwrap();
        let Verdict::Accept(liar) = gate.decide(&Seen::Relay(p), &listed, None, now) else {
            panic!("accepted");
        };
        assert_eq!(key_slots(&gate, now, &p), 2);
        // A third relay connection with P is ignored before any key check:
        // the take-over adds no slot before the proof.
        assert_eq!(
            gate.decide(&Seen::Relay(p), &listed, None, now).name(),
            "ignore"
        );
        let q_slot = liar.into_key(&q, noop()).unwrap();
        assert!(!p_session.is_taken_over());
        assert_eq!(closes.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(key_slots(&gate, now, &p), 1);
        assert_eq!(key_slots(&gate, now, &q), 1);
        drop(q_slot);
    }

    #[tokio::test]
    async fn the_flag_of_a_taken_over_handshake_ends_its_wait() {
        let gate = Gate::new();
        let now = Instant::now();
        let phone = key(1);
        let listed = move |k: &PublicKey| *k == phone;
        let Verdict::Accept(first) = gate.decide(&Seen::Relay(phone), &listed, None, now) else {
            panic!("accepted");
        };
        let Verdict::Accept(second) = gate.decide(&Seen::Relay(phone), &listed, None, now) else {
            panic!("accepted");
        };
        let waits = [first.taken_over(), second.taken_over()];
        let stranger = accept(&gate, &ip(1, true), now);
        let never = stranger.taken_over();
        let _new = stranger.into_key(&phone, noop()).unwrap();
        for wait in waits {
            tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .expect("the take-over ends the wait of the handshake");
        }
        // The new connection was a stranger at the take-over: its own wait
        // stays.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), never)
                .await
                .is_err()
        );
        drop((first, second));
    }

    #[test]
    fn the_test_endpoint_has_no_relay_and_no_public_service() {
        assert!(!NetConfig::loopback().is_public());
        assert!(NetConfig::public().is_public());
    }
}
