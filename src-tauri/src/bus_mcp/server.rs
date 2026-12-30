//! `BusServer`: the Streamable HTTP server of `rmcp` in `axum`, on loopback
//! (`docs/design.md`, section 5.1; PRD 9 and 12).
//!
//! The boundary of the bus is loopback, the member token and, where the peer
//! check runs, the process of the bind (#431;
//! `docs/design-agent-identity.md`, section 7). Each process of the user can
//! connect to the port. Only a process with a token can call a tool, and
//! with the peer check only the process that the driver bound to the token.
//! The connection rules follow one principle: a connection that has not
//! proved a valid token costs the server almost nothing, and takes the place
//! of a connection that did only when each other connection is proven or
//! busy ([`victim`]).
//!
//! The server accepts each connection itself and serves it with `hyper`
//! (HTTP/1.1 only):
//!
//! - At most [`MAX_CONNECTIONS`] connections are open. At the cap, a new
//!   connection replaces a connection with no request in progress: the
//!   oldest one that made no valid request (silent or with a part of a
//!   head), else the connection with a valid request that is idle for the
//!   longest time ([`victim`]). Only when each connection has a request in
//!   progress is the new one closed.
//! - A new connection must send its first full request head in
//!   [`FIRST_HEAD_LIMIT`]. A connection that made a request with a valid
//!   token can be idle for [`IDLE_LIMIT`] between two requests. The idle
//!   time starts when a handler returns, so it also limits the write of an
//!   answer that the client does not read.
//! - `hyper` reads at most [`READ_BUFFER_BYTES`] ahead, so a client cannot
//!   queue many pipelined requests. A longer head gets `431`.
//! - Each request, with its body, must end in [`REQUEST_LIMIT`]. Else the
//!   answer is `408`.
//! - A member has at most [`MAX_MEMBER_REQUESTS`] requests in progress. One
//!   more gets `429`.
//! - Each refusal of the layer (`404`, `403`, `405`, `429`) has
//!   `connection: close` and an empty body: the connection closes.
//! - [`BusServer::stop`] closes each connection with no request in progress
//!   at once. A request in progress gets `503`. A drop closes each
//!   connection at once, with no answer.
//!
//! Each request goes through [`handle`] before `rmcp` sees it:
//!
//! 1. The path must be `/mcp/<token>` with a valid token. Else `404` at
//!    once, with no wait and no lookup.
//! 2. The peer check (#431), where it runs: [`BusServer::start`] runs it
//!    only where `platform::PEER_CHECK_ON` is true (macOS in v0.2.0, owner
//!    decision O9), and [`BusServer::start_with_lookup`] runs it on each
//!    system. No setting turns it off (owner decision O6). The steps 2 to 5
//!    of design section 7.1, in [`check_peer`]:
//!    - a connection that proved the bound identity of the token before
//!      (the cache of the pair of connection and bound identity) passes at
//!      once;
//!    - else the request takes one of the [`MAX_PEER_PENDING`] places of the
//!      bind slot of its token, then waits for the bind of the driver. The
//!      two waits together end at [`BIND_WAIT`];
//!    - the bound process must still live with its start time;
//!    - the owner of the client end of the connection, from the lookup of
//!      the OS (in `spawn_blocking`, at most [`LOOKUP_LIMIT`]), must pass
//!      `PeerProcess::learn` with the read of the process table of the
//!      lookup. The learn step runs after the blocking thread, in the time
//!      limit, and only while the slot still holds the process of the check.
//!
//!    Each other result is `404`: a refusal, an error, a time limit or an
//!    unknown state (fail closed). A refused request takes no member slot.
//!    Only the first refusal of each token, bound record, phase (before and
//!    after the seal) and class is reported: one warning (the member and the
//!    class, never the token or an address) and one [`BusEvent::PeerRefused`]
//!    with `try_send` only. Each later one writes a debug line. When no
//!    candidate holds the socket, only the first such refusal of a phase
//!    reads each process for the class; each later one looks only in the
//!    tree of the member. The classes "in the tree" and "unknown" mark the
//!    slot while it still holds the process of the check.
//! 3. The request must have exactly one `Host`, `127.0.0.1:<port>` or
//!    `localhost:<port>`, a request target with no authority, and no
//!    `Origin` header. Else `403`. A browser sends `Origin` with each
//!    `POST`, also with a form or a "no-cors" request, and a page that uses
//!    DNS rebinding sends its own host name.
//! 4. The method must be `POST`. Else `405`. A browser can send a `GET` or a
//!    `HEAD` with no `Origin` (an image, a link), so this check does not
//!    depend on `rmcp`.
//! 5. [`mcp_request`] makes a new request for `rmcp`: the path `/mcp` (no
//!    token), the method, the version, the headers and the body, and the
//!    [`MemberRef`] of the token as the only extension. `rmcp` and the tools
//!    thus never see the token. The tool handler refuses a request with
//!    another path.
//!
//! `rmcp` runs with no sessions (stateless) and answers each request with one
//! JSON response. No session can expire while an agent is idle, and no
//! session stays in memory after a token is revoked.
//!
//! No response has a CORS header. The token and the URL never go in a log
//! line.

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, MetaObject, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::task::{AbortHandle, Id, JoinHandle, JoinSet};
use tokio::time::Instant;
use tower_service::Service as _;

use super::tokens::{PATH_PREFIX, TokenTable};
use super::tools::{self, ToolSpec};
use super::{BusEndpoints, BusError, BusEvent, MemberRef, SERVER_NAME, ToolError, ToolOutcome};
use crate::drivers::{BusPeer, BusUrl, PeerProcess, PeerState};
use crate::hub::HubHandle;
use crate::model::MemberId;
use crate::process::platform::{self, IdentityCheck, ProcessFacts, ProcessIdentity};
use crate::store::Store;

/// The largest body of a request. A `send` body has at most 32 KB, and JSON
/// can write each byte as six characters (`\u001b`).
pub const MAX_REQUEST_BYTES: usize = 256 * 1024;

/// The most connections that are open at the same time. Each agent uses one
/// or two.
pub const MAX_CONNECTIONS: usize = 64;

/// The time from the accept of a connection to its first full request head.
/// A local HTTP client sends its request at once.
pub const FIRST_HEAD_LIMIT: Duration = Duration::from_secs(3);

/// The time that a connection that made a request with a valid token can be
/// idle: from the end of a handler (the write of the answer included) to the
/// next full request head.
pub const IDLE_LIMIT: Duration = Duration::from_secs(30);

/// The time for a full request: the body and the answer of the tool.
pub const REQUEST_LIMIT: Duration = Duration::from_secs(30);

/// The most requests in progress for one member, over all its connections.
pub const MAX_MEMBER_REQUESTS: usize = 4;

/// The bytes that `hyper` reads ahead of the request in progress. It bounds
/// the pipelined requests of a client. It is more than a request head.
pub const READ_BUFFER_BYTES: usize = 16 * 1024;

/// The time that a request in progress gets to send its `503` after a stop.
/// Then each connection that is left is aborted.
pub const STOP_GRACE: Duration = Duration::from_secs(2);

/// The pause after a failed `accept`, for example when the process has no
/// free file descriptor.
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);

/// The time between two log lines of one episode at the connection cap. An
/// episode ends only when the count stayed below the cap for this time.
pub const PRESSURE_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// The path that `rmcp` sees. It holds no token.
const MCP_PATH: &str = "/mcp";

/// New (#431): the longest wait of a request with a valid token in the peer
/// steps: for a place ([`MAX_PEER_PENDING`]) and for the bind of the driver,
/// together, from the start of the wait (`docs/design-agent-identity.md`,
/// section 7.1, step 3). A CLI connects 160 to 390 ms after its start.
pub const BIND_WAIT: Duration = Duration::from_secs(2);

/// New (#431): the longest time of one lookup of the owner of a connection,
/// with the read of the process table. A lookup over it refuses the request.
pub const LOOKUP_LIMIT: Duration = Duration::from_secs(1);

/// New (#431): the requests of one token in the peer steps at the same time
/// (one place set for each bind slot, so a revoked token holds no place of
/// the new one). Spike S1 case 7 saw at most 2 parallel new connections of
/// one CLI at its start (`docs/design-agent-identity.md`, section 14).
pub const MAX_PEER_PENDING: usize = 4;

/// #565: the start of the log message of each refusal of the peer check
/// (the warning and the debug line of `finish_refusal`). The live tests
/// find each refusal by this text, so a change of the text cannot hide a
/// refusal from them.
pub const PEER_REFUSAL_LOG: &str = "the bus refused a request with the token of a member";

/// The bound identities that one connection proved and keeps. More than one
/// only when one connection carries requests of processes that changed, so
/// a few are enough. The oldest goes first.
const PROVEN_IDENTITIES: usize = 8;

// The places must hold the parallel new connections of each CLI at its
// start (S1 case 7: 2), with a margin.
const _: () = assert!(MAX_PEER_PENDING > 2 && MAX_PEER_PENDING <= 16);
// The bind wait covers a slow start of a CLI, but stays short: a request
// with a valid token is busy during the wait.
const _: () = assert!(BIND_WAIT.as_millis() >= 1000 && BIND_WAIT.as_secs() <= 5);
const _: () = assert!(LOOKUP_LIMIT.as_millis() >= 100 && LOOKUP_LIMIT.as_secs() <= 2);
// The peer steps end well before the request limit: the bind wait, the
// lookup, and for the first refusal of a slot the lookup of the class.
const _: () =
    assert!(BIND_WAIT.as_millis() + 2 * LOOKUP_LIMIT.as_millis() < REQUEST_LIMIT.as_millis() / 2);

/// New (#431): the owner check of a connection. The product uses the OS
/// (`platform::loopback_connection_owner`). Tests give a fake.
pub trait PeerLookup: Send + Sync {
    /// The one process of `candidates` that holds the client end of the
    /// connection: the local address `client` and the remote address
    /// `server`. `Ok(None)` when no candidate holds it. An error means
    /// "cannot tell", and the bus refuses.
    ///
    /// # Errors
    ///
    /// Each error of the read, and more than one holder.
    fn owner(
        &self,
        candidates: &[ProcessIdentity],
        client: SocketAddrV4,
        server: SocketAddrV4,
    ) -> std::io::Result<Option<ProcessIdentity>>;
}

/// The lookup of the OS.
struct OsLookup;

impl PeerLookup for OsLookup {
    fn owner(
        &self,
        candidates: &[ProcessIdentity],
        client: SocketAddrV4,
        server: SocketAddrV4,
    ) -> std::io::Result<Option<ProcessIdentity>> {
        platform::loopback_connection_owner(candidates, client, server)
    }
}

/// New (#431): the reason of a refusal of a request with a valid token
/// (`docs/design-agent-identity.md`, section 7.5). In the log and in
/// [`BusEvent::PeerRefused`] only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRefusal {
    /// No bind came in [`BIND_WAIT`].
    NotBound,
    /// The bound process ended, or another process has its pid, or the slot
    /// took another process during the check.
    Gone,
    /// The lookup found that the bound process does not hold the connection.
    OtherProcess,
    /// The bus cannot tell: no free place in time, an error or a time limit
    /// of the lookup, more than one holder, or no address of the connection.
    Unknown,
}

impl PeerRefusal {
    /// The name in the log (design section 7.5).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotBound => "not_bound",
            Self::Gone => "gone",
            Self::OtherProcess => "other_process",
            Self::Unknown => "unknown",
        }
    }
}

/// New (#431): who the owner of a refused connection is
/// (`docs/design-agent-identity.md`, section 7.5). For the message only,
/// never for access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedOwner {
    /// The lookup found the owner: the bound identity, the leader, or a
    /// descendant of one of them.
    InTree,
    /// No lookup result: a wait ended, the lookup failed or passed
    /// [`LOOKUP_LIMIT`], more than one process holds the socket, or no
    /// process that the app can read holds it.
    Unknown,
    /// The lookup found an owner outside the tree.
    Other,
}

impl RefusedOwner {
    /// The name in the log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InTree => "in_tree",
            Self::Unknown => "unknown",
            Self::Other => "other",
        }
    }

    /// `true` for the classes that mark the bind slot
    /// (`BusPeer::mark_refused`): a process of the CLI of the member, or
    /// "cannot tell". A copy of the token in another process does not mark
    /// it.
    fn marks_the_slot(self) -> bool {
        matches!(self, Self::InTree | Self::Unknown)
    }
}

// A `send` that the hub answers late must get the text of
// `SEND_TIMEOUT_TEXT`, not `408`: `members` and `read_log` do two reads of
// `ANSWER_LIMIT` each. The CLIs end a silent call after 60 s.
const _: () = assert!(REQUEST_LIMIT.as_millis() > 2 * tools::ANSWER_LIMIT.as_millis());
const _: () = assert!(REQUEST_LIMIT.as_secs() < 60);
const _: () = assert!(FIRST_HEAD_LIMIT.as_millis() * 5 <= IDLE_LIMIT.as_millis());
// A local client sends its head in much less than 1 s. More than 10 s lets a
// silent connection stay long.
const _: () = assert!(FIRST_HEAD_LIMIT.as_secs() >= 1 && FIRST_HEAD_LIMIT.as_secs() <= 10);
// An agent is idle between two tool calls. More than 2 minutes keeps sockets
// for nothing.
const _: () = assert!(IDLE_LIMIT.as_secs() >= 10 && IDLE_LIMIT.as_secs() <= 120);
// A GUI app on macOS has 256 file descriptors. The cap must stay well below.
const _: () = assert!(MAX_CONNECTIONS >= 16 && MAX_CONNECTIONS <= 128);
// More than one call of an agent at a time is possible; more than a few is
// not normal.
const _: () = assert!(MAX_MEMBER_REQUESTS >= 2 && MAX_MEMBER_REQUESTS <= 16);
// `hyper` needs at least 8 KiB. A head of a CLI is much less than 16 KiB.
const _: () = assert!(READ_BUFFER_BYTES >= 8 * 1024 && READ_BUFFER_BYTES <= 64 * 1024);

/// The limits of the HTTP layer. Tests use shorter values.
#[derive(Debug, Clone, Copy)]
struct Limits {
    first_head: Duration,
    idle: Duration,
    request: Duration,
    connections: usize,
    member_requests: usize,
    stop_grace: Duration,
    pressure_log: Duration,
    /// #431: [`BIND_WAIT`].
    bind_wait: Duration,
    /// #431: [`LOOKUP_LIMIT`].
    lookup: Duration,
    /// #431: [`MAX_PEER_PENDING`].
    peer_pending: usize,
}

impl Limits {
    const DEFAULT: Self = Self {
        first_head: FIRST_HEAD_LIMIT,
        idle: IDLE_LIMIT,
        request: REQUEST_LIMIT,
        connections: MAX_CONNECTIONS,
        member_requests: MAX_MEMBER_REQUESTS,
        stop_grace: STOP_GRACE,
        pressure_log: PRESSURE_LOG_INTERVAL,
        bind_wait: BIND_WAIT,
        lookup: LOOKUP_LIMIT,
        peer_pending: MAX_PEER_PENDING,
    };
}

/// What the HTTP layer and the tool handler share.
struct BusCore {
    tokens: TokenTable,
    hub: HubHandle,
    store: Store,
    /// `true` after a stop. Only [`BusServer`] sends it, so the serve task
    /// and each connection stop only on that signal.
    stopped: watch::Sender<bool>,
    /// The requests in progress of each member.
    member_requests: Mutex<HashMap<MemberId, usize>>,
    /// #431: the lookup of the peer check. `None`: no peer check (Windows
    /// and Linux in v0.2.0, owner decision O9).
    peer_check: Option<Arc<dyn PeerLookup>>,
    /// #431: the places of the peer steps of each bind slot, by the address
    /// of the slot. An entry lives only while a [`PeerPlace`] of it lives,
    /// and each `PeerPlace` holds its slot, so no other slot can have the
    /// same address in that time.
    peer_places: Mutex<HashMap<usize, Arc<Semaphore>>>,
    /// #431: the refusals that the bus reported (design section 7.5): at
    /// most one for each bind slot, process record and phase (before the
    /// seal, after the seal). An entry of a revoked token or of a dropped
    /// record goes at the next claim.
    reported: Mutex<Vec<Reported>>,
    /// #431: the channel of [`BusEvent`] to the supervisor manager.
    events: Mutex<Option<mpsc::Sender<BusEvent>>>,
}

impl BusCore {
    async fn call(&self, member: &MemberRef, tool: &str, args: Value) -> ToolOutcome {
        tools::call(&self.hub, &self.store, &self.tokens, member, tool, args).await
    }

    /// #431: takes one of the `limit` places of the peer steps of `slot`,
    /// and waits for one until `deadline`. `None` when no place came.
    async fn peer_place(
        &self,
        slot: &Arc<BusPeer>,
        limit: usize,
        deadline: Instant,
    ) -> Option<PeerPlace<'_>> {
        let key = Arc::as_ptr(slot) as usize;
        let semaphore = Arc::clone(
            self.peer_places
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(key)
                .or_insert_with(|| Arc::new(Semaphore::new(limit))),
        );
        // The place exists before the wait, so that its drop removes the
        // entry also after a wait that ended with no permit.
        let mut place = PeerPlace {
            core: self,
            key,
            semaphore: Arc::clone(&semaphore),
            permit: None,
            _slot: Arc::clone(slot),
        };
        match tokio::time::timeout_at(deadline, semaphore.acquire_owned()).await {
            Ok(Ok(permit)) => {
                place.permit = Some(permit);
                Some(place)
            }
            // The time ended, or the semaphore closed (never: no code closes
            // it).
            Ok(Err(_)) | Err(_) => None,
        }
    }

    /// #431: `true` for the first claim of `key` for `slot` with `process`
    /// in the phase `after_seal` (design section 7.5). For a class, only
    /// that refusal is reported (one warning, one [`BusEvent::PeerRefused`]):
    /// at most one report for each class, so at most three for each slot,
    /// record and phase. For [`ReportKey::WideRead`], only that refusal reads
    /// each process for its class. Each later call for the same key gives
    /// `false`. The claim and the record are one step under the lock, so two
    /// refusals at the same time cannot both be the first.
    fn claim_report(
        &self,
        slot: &Arc<BusPeer>,
        process: Option<&Arc<PeerProcess>>,
        after_seal: bool,
        key: ReportKey,
    ) -> bool {
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        reported.retain(Reported::is_live);
        if reported
            .iter()
            .any(|known| known.is(slot, process, after_seal, key))
        {
            return false;
        }
        reported.push(Reported {
            slot: Arc::downgrade(slot),
            process: process.map(Arc::downgrade),
            after_seal,
            key,
        });
        true
    }

    /// #431: `true` when `key` was claimed for `slot` with `process` in the
    /// phase `after_seal`. A read only: it claims nothing.
    fn has_report(
        &self,
        slot: &Arc<BusPeer>,
        process: Option<&Arc<PeerProcess>>,
        after_seal: bool,
        key: ReportKey,
    ) -> bool {
        self.reported
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|known| known.is(slot, process, after_seal, key))
    }

    /// #431: gives `event` to the supervisor with `try_send`: the bus never
    /// waits for the supervisor. A full or closed channel drops it.
    fn send_event(&self, event: BusEvent) {
        let events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(events) = events.as_ref()
            && events.try_send(event).is_err()
        {
            tracing::debug!("the bus dropped an event for the supervisor");
        }
    }

    /// Takes one of the request slots of the member. `None` when it has
    /// `limit` requests in progress.
    fn take_member_slot(&self, member: &MemberId, limit: usize) -> Option<MemberSlot<'_>> {
        let mut counts = self
            .member_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = counts.entry(member.clone()).or_insert(0);
        if *count >= limit {
            return None;
        }
        *count += 1;
        Some(MemberSlot {
            core: self,
            member: member.clone(),
        })
    }
}

/// #431: what a claim of [`BusCore::claim_report`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportKey {
    /// The one report of a class.
    Class(RefusedOwner),
    /// The one read of each process for the class of a refusal where no
    /// candidate holds the socket ([`classify_owner`]).
    WideRead,
}

/// #431: the key of one claim (see [`BusCore::claim_report`]).
struct Reported {
    slot: Weak<BusPeer>,
    /// `None`: a refusal with no bound process (no bind, no address).
    process: Option<Weak<PeerProcess>>,
    after_seal: bool,
    key: ReportKey,
}

impl Reported {
    /// The slot and the record (if any) still exist.
    fn is_live(&self) -> bool {
        self.slot.strong_count() > 0
            && self
                .process
                .as_ref()
                .is_none_or(|process| process.strong_count() > 0)
    }

    fn is(
        &self,
        slot: &Arc<BusPeer>,
        process: Option<&Arc<PeerProcess>>,
        after_seal: bool,
        key: ReportKey,
    ) -> bool {
        let same_process = match (&self.process, process) {
            (None, None) => true,
            (Some(known), Some(process)) => known
                .upgrade()
                .is_some_and(|known| Arc::ptr_eq(&known, process)),
            _ => false,
        };
        self.after_seal == after_seal
            && self.key == key
            && same_process
            && self
                .slot
                .upgrade()
                .is_some_and(|known| Arc::ptr_eq(&known, slot))
    }
}

/// #431: one place of the peer steps of a bind slot. The drop frees it, and
/// removes the entry of the slot when no other place of it lives.
struct PeerPlace<'a> {
    core: &'a BusCore,
    key: usize,
    semaphore: Arc<Semaphore>,
    permit: Option<OwnedSemaphorePermit>,
    /// Keeps the address of the slot (the key) for this slot.
    _slot: Arc<BusPeer>,
}

impl Drop for PeerPlace<'_> {
    fn drop(&mut self) {
        // The permit holds the semaphore too: free it first.
        drop(self.permit.take());
        let mut places = self
            .core
            .peer_places
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Each other holder (a place, a wait) took its handle under this
        // lock, so the count is exact here: the map and this place.
        if Arc::strong_count(&self.semaphore) <= 2 {
            places.remove(&self.key);
        }
    }
}

/// One request in progress of a member. The drop frees the slot.
struct MemberSlot<'a> {
    core: &'a BusCore,
    member: MemberId,
}

impl Drop for MemberSlot<'_> {
    fn drop(&mut self) {
        let mut counts = self
            .core
            .member_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = counts.get_mut(&self.member) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.member);
            }
        }
    }
}

/// The bus MCP server. It holds the token table, the hub handle and the store.
///
/// A drop of the last `Arc` ends the serve task and closes each connection
/// at once.
pub struct BusServer {
    core: Arc<BusCore>,
    addr: SocketAddr,
    limits: Limits,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Makes a second `stop` wait for the first one.
    stopping: tokio::sync::Mutex<()>,
}

impl fmt::Debug for BusServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BusServer")
            .field("port", &self.addr.port())
            .field("tokens", &self.core.tokens)
            .field("running", &self.is_running())
            .finish()
    }
}

impl BusServer {
    /// Binds `127.0.0.1` on a free port and starts to serve.
    ///
    /// # Errors
    ///
    /// Returns [`BusError::Bind`] when the port cannot be bound.
    /// #431: the peer check runs only where `platform::PEER_CHECK_ON` is
    /// true (macOS in v0.2.0, owner decision O9), with the lookup of the OS.
    /// On the other systems the bus runs no peer check: a valid token is
    /// enough there, as in v0.1.0. No setting changes this (owner decision
    /// O6).
    pub async fn start(hub: HubHandle, store: Store) -> Result<Arc<Self>, BusError> {
        Self::start_with(hub, store, 0, Limits::DEFAULT, os_peer_check()).await
    }

    /// New (#431): [`BusServer::start`] with another lookup of the owner of
    /// a connection, and always with the peer check, on each system. Tests
    /// only.
    ///
    /// # Errors
    ///
    /// Returns [`BusError::Bind`] when the port cannot be bound.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn start_with_lookup(
        hub: HubHandle,
        store: Store,
        lookup: Arc<dyn PeerLookup>,
    ) -> Result<Arc<Self>, BusError> {
        Self::start_with(hub, store, 0, Limits::DEFAULT, Some(lookup)).await
    }

    /// [`BusServer::start`] on a given port (0 is a free port) with given
    /// limits and peer check.
    async fn start_with(
        hub: HubHandle,
        store: Store,
        port: u16,
        limits: Limits,
        peer_check: Option<Arc<dyn PeerLookup>>,
    ) -> Result<Arc<Self>, BusError> {
        // Loopback only (PRD 12, "Local only"). Never `0.0.0.0`.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let (stopped, stop_signal) = watch::channel(false);
        let core = Arc::new(BusCore {
            tokens: TokenTable::new(addr),
            hub,
            store,
            stopped,
            member_requests: Mutex::new(HashMap::new()),
            peer_check,
            peer_places: Mutex::new(HashMap::new()),
            reported: Mutex::new(Vec::new()),
            events: Mutex::new(None),
        });

        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_allowed_hosts(allowed_hosts(port))
            .enforce_origin_validation()
            .with_max_request_body_bytes(MAX_REQUEST_BYTES);
        let handler_core = Arc::clone(&core);
        let mcp = StreamableHttpService::new(
            move || {
                Ok(BusHandler {
                    core: Arc::clone(&handler_core),
                })
            },
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let app = Router::new().fallback(handle).with_state(AppState {
            core: Arc::clone(&core),
            mcp,
            port,
            limits,
        });

        let task = tokio::spawn(serve(listener, app, stop_signal, limits));
        tracing::info!(
            port,
            peer_check = core.peer_check.is_some(),
            "the bus server listens on loopback"
        );
        Ok(Arc::new(Self {
            core,
            addr,
            limits,
            task: Mutex::new(Some(task)),
            stopping: tokio::sync::Mutex::new(()),
        }))
    }

    fn lock_task(&self) -> MutexGuard<'_, Option<JoinHandle<()>>> {
        self.task.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Revokes each token and sends the stop signal. Returns the serve task,
    /// or `None` when the server already stopped.
    fn begin_stop(&self) -> Option<JoinHandle<()>> {
        self.core.tokens.clear();
        let task = self.lock_task().take()?;
        self.core.stopped.send_replace(true);
        Some(task)
    }

    /// The port of the server.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The address that the server listens on. The IP is always `127.0.0.1`.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Ends the serve task and each connection. After it, a URL of this
    /// server gets no connection, and each token is revoked. A connection
    /// with no request in progress closes at once. A request in progress
    /// gets `503`; then its connection closes, at the latest after
    /// [`STOP_GRACE`]. A second call waits until the first one ends.
    pub async fn stop(&self) {
        let _one_at_a_time = self.stopping.lock().await;
        let Some(mut task) = self.begin_stop() else {
            return;
        };
        // The serve task ends in `stop_grace`. The second `stop_grace` is a
        // margin.
        let limit = self.limits.stop_grace.saturating_mul(2);
        if tokio::time::timeout(limit, &mut task).await.is_err() {
            tracing::warn!("the bus server did not stop in time; it is aborted");
            task.abort();
            let _ = task.await;
        }
        tracing::info!("the bus server stopped");
    }

    /// The tool logic with no HTTP. Tests and `FakeDriver` use it.
    pub async fn call(&self, member: &MemberRef, tool: &str, args: Value) -> ToolOutcome {
        self.core.call(member, tool, args).await
    }

    /// The member of a URL that this server issued and did not revoke. A
    /// fake bus of the tests finds the caller of [`BusServer::call`] with it.
    pub fn resolve(&self, url: &BusUrl) -> Option<MemberRef> {
        self.core.tokens.resolve_url(url)
    }

    /// `true` until [`BusServer::stop`] ran.
    pub fn is_running(&self) -> bool {
        self.lock_task().is_some()
    }

    /// New (#431): `true` when this server runs the peer check.
    pub fn checks_peers(&self) -> bool {
        self.core.peer_check.is_some()
    }

    /// New (#431): the channel of the events of the bus to the supervisor
    /// manager (`state.rs` makes it). The bus uses `try_send` only. A second
    /// call replaces the channel.
    pub fn send_events_to(&self, events: mpsc::Sender<BusEvent>) {
        *self
            .core
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(events);
    }

    /// Tests: issues a token and binds it to the test process
    /// (`fake::bind_test_process`), as the `FakeDriver` does at a start.
    #[cfg(test)]
    pub(crate) fn issue_bound(&self, member: &MemberRef) -> Result<BusUrl, BusError> {
        let url = BusEndpoints::issue(self, member)?;
        crate::drivers::fake::bind_test_process(&url)
            .map_err(|error| BusError::Serve(error.to_string()))?;
        Ok(url)
    }
}

/// #431: the lookup of [`BusServer::start`]: the OS where the peer check is
/// on, else none.
fn os_peer_check() -> Option<Arc<dyn PeerLookup>> {
    platform::PEER_CHECK_ON.then(|| Arc::new(OsLookup) as Arc<dyn PeerLookup>)
}

impl Drop for BusServer {
    fn drop(&mut self) {
        // The serve task holds the core, so it does not see the drop. Stop it
        // here, with no wait: the abort drops the listener and the `JoinSet`
        // of the connections, and so closes each socket.
        if let Some(task) = self.begin_stop() {
            task.abort();
        }
    }
}

impl BusEndpoints for BusServer {
    fn issue(&self, member: &MemberRef) -> Result<BusUrl, BusError> {
        self.core.tokens.issue(member).map_err(|error| {
            tracing::error!(%error, member = %member.member, "no random bytes for a bus token");
            BusError::NoRandom(error.to_string())
        })
    }

    fn revoke(&self, member: &MemberId) {
        self.core.tokens.revoke(member);
    }

    fn redact(&self, text: &str) -> String {
        self.core.tokens.redact(text)
    }
}

/// The values of `Host` that the server accepts.
fn allowed_hosts(port: u16) -> [String; 2] {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
}

/// Waits for the stop signal. A closed channel also counts as a stop.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await;
}

/// The state of one connection that the accept loop and the connection task
/// share.
struct Connection {
    /// The requests of the connection in a handler.
    busy: AtomicUsize,
    /// `true` after a request with a valid token.
    proven: AtomicBool,
    /// When the connection was accepted, or when its last handler returned.
    idle_since: Mutex<Instant>,
    /// Wakes the connection task when `busy` or `proven` changes.
    changed: Notify,
    /// #431: the client end of the connection (the remote address of the
    /// accepted socket), as IPv4. `None` when the system gave no IPv4
    /// address: then the peer check refuses each request of it.
    client: Option<SocketAddrV4>,
    /// #431: the server end (the local address of the accepted socket).
    server: Option<SocketAddrV4>,
    /// #431: the bound identities that a request of this connection proved
    /// (the cache key is the pair of the connection and the bound identity,
    /// design section 7.1), at most [`PROVEN_IDENTITIES`].
    proven_for: Mutex<Vec<ProcessIdentity>>,
}

/// The IPv4 form of an address: an IPv4 address, or an IPv6 address that
/// maps one.
fn ipv4_of(addr: SocketAddr) -> Option<SocketAddrV4> {
    match addr {
        SocketAddr::V4(addr) => Some(addr),
        SocketAddr::V6(addr) => addr
            .ip()
            .to_ipv4_mapped()
            .map(|ip| SocketAddrV4::new(ip, addr.port())),
    }
}

impl Connection {
    fn new(client: Option<SocketAddr>, server: Option<SocketAddr>) -> Self {
        Self {
            busy: AtomicUsize::new(0),
            proven: AtomicBool::new(false),
            idle_since: Mutex::new(Instant::now()),
            changed: Notify::new(),
            client: client.and_then(ipv4_of),
            server: server.and_then(ipv4_of),
            proven_for: Mutex::new(Vec::new()),
        }
    }

    /// #431: `true` when a request of this connection proved `identity`.
    fn proved(&self, identity: ProcessIdentity) -> bool {
        self.proven_for
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&identity)
    }

    /// #431: keeps the proof of `identity` for this connection.
    fn keep_proof(&self, identity: ProcessIdentity) {
        let mut proven = self
            .proven_for
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if proven.contains(&identity) {
            return;
        }
        if proven.len() >= PROVEN_IDENTITIES {
            proven.remove(0);
        }
        proven.push(identity);
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
    }

    fn is_proven(&self) -> bool {
        self.proven.load(Ordering::SeqCst)
    }

    fn prove(&self) {
        self.proven.store(true, Ordering::SeqCst);
        self.changed.notify_one();
    }

    fn idle_since(&self) -> Instant {
        *self
            .idle_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// When the connection closes if nothing happens. `None` while a request
    /// is in progress.
    fn deadline(&self, limits: &Limits) -> Option<Instant> {
        if self.is_busy() {
            return None;
        }
        let limit = if self.is_proven() {
            limits.idle
        } else {
            limits.first_head
        };
        Some(self.idle_since() + limit)
    }
}

/// One request of a connection in a handler. The drop starts the idle time.
struct Busy(Arc<Connection>);

impl Busy {
    fn new(connection: &Arc<Connection>) -> Self {
        connection.busy.fetch_add(1, Ordering::SeqCst);
        connection.changed.notify_one();
        Self(Arc::clone(connection))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        *self
            .0
            .idle_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
        self.0.changed.notify_one();
    }
}

/// The connection of a request, as a request extension for [`handle`].
#[derive(Clone)]
struct ConnectionTag(Arc<Connection>);

/// One open connection in the accept loop, in the order of the accept.
struct Slot {
    task: Id,
    abort: AbortHandle,
    connection: Arc<Connection>,
}

/// Counts the connections that the cap closed in one episode, and limits the
/// log lines: one at the start, at most one each `interval` while it lasts,
/// and one at the end. An episode ends only when the count of connections
/// stayed below the cap for `interval`, so a count that goes over the cap
/// and back again gives no new line.
struct Pressure {
    interval: Duration,
    since: Option<Instant>,
    last_line: Option<Instant>,
    below_since: Option<Instant>,
    replaced: u64,
    refused: u64,
}

impl Pressure {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            since: None,
            last_line: None,
            below_since: None,
            replaced: 0,
            refused: 0,
        }
    }

    /// A new connection at the cap: `refused` when it was closed, else it
    /// replaced an older one.
    fn note(&mut self, refused: bool) {
        let now = Instant::now();
        self.below_since = None;
        if self.since.is_none() {
            self.since = Some(now);
            self.last_line = Some(now);
            tracing::warn!(
                "the bus is at its connection cap; it replaces idle connections with new ones"
            );
        }
        if refused {
            self.refused += 1;
        } else {
            self.replaced += 1;
        }
        if self
            .last_line
            .is_some_and(|last| now.duration_since(last) >= self.interval)
        {
            self.last_line = Some(now);
            tracing::warn!(
                replaced = self.replaced,
                refused = self.refused,
                "the bus is still at its connection cap"
            );
        }
    }

    /// The count of connections is below the cap.
    fn below(&mut self) {
        if self.since.is_some() && self.below_since.is_none() {
            self.below_since = Some(Instant::now());
        }
    }

    /// When the episode ends if the count stays below the cap.
    fn end_at(&self) -> Option<Instant> {
        self.below_since.map(|below| below + self.interval)
    }

    /// Ends the episode with one line.
    fn end(&mut self) {
        if let Some(since) = self.since.take() {
            tracing::warn!(
                replaced = self.replaced,
                refused = self.refused,
                seconds = since.elapsed().as_secs(),
                "the bus is below its connection cap again"
            );
        }
        *self = Self::new(self.interval);
    }
}

/// The index of the connection to replace at the cap, from the connections
/// with no request in progress:
///
/// 1. a connection that never made a request with a valid token, the oldest
///    accept first, whatever it sent: silent, or a part of a head. A class for
///    "sent a byte" would protect an attacker more than a member, because one
///    byte costs nothing and a new connection of a member is silent until its
///    task reads its head;
/// 2. else a connection that made a request with a valid token, the one that
///    is idle for the longest time first.
///
/// `None` when each connection has a request in progress.
fn victim(slots: &[Slot]) -> Option<usize> {
    slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| !slot.connection.is_busy())
        .min_by_key(|(index, slot)| {
            let connection = &slot.connection;
            let proven = connection.is_proven();
            // With no valid request the accept order (the index) decides.
            let idle_since = proven.then(|| connection.idle_since());
            (proven, idle_since, *index)
        })
        .map(|(index, _)| index)
}

/// The accept loop. It ends at the stop signal, then gives the open
/// connections `stop_grace`, then aborts each one that is left.
async fn serve(
    listener: TcpListener,
    app: Router,
    mut stop: watch::Receiver<bool>,
    limits: Limits,
) {
    let mut connections = JoinSet::new();
    let mut slots: Vec<Slot> = Vec::new();
    let mut pressure = Pressure::new(limits.pressure_log);
    let connection_stop = stop.clone();
    loop {
        tokio::select! {
            biased;
            () = stopped(&mut stop) => break,
            Some(ended) = connections.join_next_with_id(), if !connections.is_empty() => {
                let task = match ended {
                    Ok((task, ())) => task,
                    Err(error) => error.id(),
                };
                slots.retain(|slot| slot.task != task);
                if slots.len() < limits.connections {
                    pressure.below();
                }
            }
            () = sleep_until(pressure.end_at()) => pressure.end(),
            accepted = listener.accept() => match accepted {
                Ok((stream, client)) => {
                    if slots.len() >= limits.connections {
                        // A head that the connection task parses between
                        // this check and the abort runs its request while the
                        // client gets a reset. The window is a few hundred
                        // nanoseconds.
                        match victim(&slots) {
                            Some(index) => {
                                slots.remove(index).abort.abort();
                                pressure.note(false);
                            }
                            None => {
                                pressure.note(true);
                                drop(stream);
                                continue;
                            }
                        }
                    }
                    let server = stream.local_addr().ok();
                    let connection = Arc::new(Connection::new(Some(client), server));
                    let abort = connections.spawn(serve_connection(
                        stream,
                        app.clone(),
                        connection_stop.clone(),
                        limits,
                        Arc::clone(&connection),
                    ));
                    slots.push(Slot { task: abort.id(), abort, connection });
                }
                Err(error) => {
                    tracing::warn!(%error, "the bus cannot accept a connection");
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                }
            },
        }
    }
    drop(listener);
    pressure.end();
    if !drain(&mut connections, limits.stop_grace).await {
        tracing::warn!("a bus connection did not close in time; it is aborted");
    }
}

/// Waits at most `grace` for each task of the set, then aborts each task
/// that is left. `false` when a task had to be aborted.
async fn drain(tasks: &mut JoinSet<()>, grace: Duration) -> bool {
    let all = async { while tasks.join_next().await.is_some() {} };
    let in_time = tokio::time::timeout(grace, all).await.is_ok();
    tasks.shutdown().await;
    in_time
}

/// Serves one connection until it closes, its time limit ends, or the
/// server stops.
async fn serve_connection(
    stream: TcpStream,
    app: Router,
    mut stop: watch::Receiver<bool>,
    limits: Limits,
    state: Arc<Connection>,
) {
    let service = {
        let state = Arc::clone(&state);
        hyper::service::service_fn(move |mut request: http::Request<hyper::body::Incoming>| {
            let mut app = app.clone();
            let busy = Busy::new(&state);
            request
                .extensions_mut()
                .insert(ConnectionTag(Arc::clone(&state)));
            async move {
                let _busy = busy;
                app.call(request).await
            }
        })
    };
    let connection = http1::Builder::new()
        .max_buf_size(READ_BUFFER_BYTES)
        .serve_connection(TokioIo::new(stream), service);
    let mut connection = std::pin::pin!(connection);
    loop {
        let deadline = state.deadline(&limits);
        tokio::select! {
            biased;
            () = stopped(&mut stop) => break,
            result = connection.as_mut() => {
                if let Err(error) = result {
                    tracing::debug!(%error, "a bus connection ended with an error");
                }
                return;
            }
            () = state.changed.notified() => {}
            () = sleep_until(deadline) => {
                if state.deadline(&limits).is_some_and(|end| end <= Instant::now()) {
                    tracing::debug!("the bus closes an idle connection");
                    return;
                }
            }
        }
    }
    if !state.is_busy() {
        // No request in progress: close the socket now.
        return;
    }
    // A request is in progress. `handle` answers it with `503`. Then the
    // connection closes. The serve loop aborts it after `stop_grace`.
    connection.as_mut().graceful_shutdown();
    let _ = connection.await;
}

/// Sleeps until `deadline`, or for ever with no deadline.
async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[derive(Clone)]
struct AppState {
    core: Arc<BusCore>,
    mcp: StreamableHttpService<BusHandler, NeverSessionManager>,
    port: u16,
    limits: Limits,
}

/// A refusal of the layer: only a status, no body, and `connection: close`.
fn refuse(status: StatusCode) -> Response {
    let mut response = status.into_response();
    response
        .headers_mut()
        .insert(http::header::CONNECTION, HeaderValue::from_static("close"));
    response
}

/// The HTTP layer in front of `rmcp`. See the module documentation.
///
/// The connection counts as busy from the call of this function (`Busy` in
/// `serve_connection`), also before the token check. That is safe only
/// because no step before the `404` of an unknown token waits (no `await`):
/// a request with no valid token is busy for a few microseconds and cannot
/// keep a connection busy. Keep each check before the token check free of
/// `await`.
///
/// #431: the peer check comes right after the token check, before `Host`,
/// `Origin`, the method and the member slot (`docs/design-agent-identity.md`,
/// section 7.1). Only a request with a valid token waits in it: at most
/// [`BIND_WAIT`] for a place and the bind, then at most [`LOOKUP_LIMIT`] for
/// the lookup, with at most [`MAX_PEER_PENDING`] requests of one token.
async fn handle(State(state): State<AppState>, request: Request) -> Response {
    let resolved = request
        .uri()
        .path()
        .strip_prefix(PATH_PREFIX)
        .and_then(|token| state.core.tokens.resolve(token));
    let Some((member, slot)) = resolved else {
        tracing::debug!("a bus request with no valid token");
        return refuse(StatusCode::NOT_FOUND);
    };
    if let Some(lookup) = state.core.peer_check.clone() {
        let connection = request
            .extensions()
            .get::<ConnectionTag>()
            .map(|ConnectionTag(connection)| Arc::clone(connection));
        let check = PeerCheck {
            core: &state.core,
            limits: &state.limits,
            lookup,
            member: &member,
            slot: &slot,
            path: request.uri().path(),
        };
        let mut stop = state.core.stopped.subscribe();
        let passed = tokio::select! {
            biased;
            () = stopped(&mut stop) => return refuse(StatusCode::SERVICE_UNAVAILABLE),
            passed = check_peer(check, connection.as_deref()) => passed,
        };
        if !passed {
            return refuse(StatusCode::NOT_FOUND);
        }
    }
    if !host_is_allowed(request.uri(), request.headers(), state.port)
        || request.headers().contains_key(http::header::ORIGIN)
    {
        tracing::warn!(member = %member.member, "a bus request with a foreign Host or an Origin");
        return refuse(StatusCode::FORBIDDEN);
    }
    if request.method() != Method::POST {
        tracing::debug!(member = %member.member, "a bus request with a method other than POST");
        let mut response = refuse(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(http::header::ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let Some(_slot) = state
        .core
        .take_member_slot(&member.member, state.limits.member_requests)
    else {
        tracing::debug!(member = %member.member, "a member has the most requests in progress");
        return refuse(StatusCode::TOO_MANY_REQUESTS);
    };
    let (parts, body) = request.into_parts();
    if let Some(ConnectionTag(connection)) = parts.extensions.get::<ConnectionTag>() {
        connection.prove();
    }
    let inner = mcp_request(parts, body, member.clone());
    let mut mcp = state.mcp.clone();
    let mut stop = state.core.stopped.subscribe();
    tokio::select! {
        biased;
        () = stopped(&mut stop) => refuse(StatusCode::SERVICE_UNAVAILABLE),
        answer = tokio::time::timeout(state.limits.request, mcp.call(inner)) => match answer {
            Ok(Ok(response)) => response.map(Body::new),
            Ok(Err(never)) => match never {},
            Err(_) => {
                tracing::warn!(member = %member.member, "a bus request did not end in time");
                refuse(StatusCode::REQUEST_TIMEOUT)
            }
        },
    }
}

/// #431: what [`check_peer`] needs for one request.
struct PeerCheck<'a> {
    core: &'a BusCore,
    limits: &'a Limits,
    lookup: Arc<dyn PeerLookup>,
    member: &'a MemberRef,
    /// The bind slot of the token, from the token check.
    slot: &'a Arc<BusPeer>,
    /// The path of the request, with the token. Only for a second resolve
    /// of the token after a wait; never in a log.
    path: &'a str,
}

impl PeerCheck<'_> {
    /// `true` while the token is still live with the same bind slot: a
    /// revoke, or a new token of the member, can come during a wait.
    fn token_still_live(&self) -> bool {
        self.path
            .strip_prefix(PATH_PREFIX)
            .and_then(|token| self.core.tokens.resolve(token))
            .is_some_and(|(_, slot)| Arc::ptr_eq(&slot, self.slot))
    }

    /// A refusal of a request with a valid token, with a known class: the
    /// first refusal of its slot, record, phase and class is reported (see
    /// [`PeerCheck::finish_refusal`]). Returns `false` for the caller.
    fn refuse(
        &self,
        process: Option<&Arc<PeerProcess>>,
        reason: PeerRefusal,
        owner: RefusedOwner,
    ) -> bool {
        let first = self.core.claim_report(
            self.slot,
            process,
            after_seal(process),
            ReportKey::Class(owner),
        );
        self.finish_refusal(process, reason, Some(owner), first)
    }

    /// The end of each refusal (design section 7.5). `owner` is `None` for a
    /// refusal that the bus could not classify: no candidate holds the
    /// socket, the one read of each process of the phase was used already,
    /// and no process of the tree of the member holds it. Only the first
    /// refusal of the slot, record, phase and class (`first`, from
    /// [`BusCore::claim_report`]) gives the one warning and the one
    /// [`BusEvent::PeerRefused`]; each later one only a debug line.
    /// The classes "in the tree" and "unknown" mark the slot, but only while
    /// the slot still holds the process of the check: a late refusal of the
    /// old process after a new bind (the #490 retry) does not mark the slot
    /// of the new one.
    fn finish_refusal(
        &self,
        process: Option<&Arc<PeerProcess>>,
        reason: PeerRefusal,
        owner: Option<RefusedOwner>,
        first: bool,
    ) -> bool {
        let before_seal = !after_seal(process);
        let current = process.is_none_or(|process| {
            self.slot
                .bound()
                .is_some_and(|now| Arc::ptr_eq(&now, process))
        });
        if current && owner.is_some_and(RefusedOwner::marks_the_slot) {
            self.slot.mark_refused();
        }
        match owner {
            Some(owner) if first && current => {
                tracing::warn!(
                    member = %self.member.member,
                    reason = reason.as_str(),
                    owner = owner.as_str(),
                    before_seal,
                    "{PEER_REFUSAL_LOG}: the request did not come from the process of its CLI"
                );
                self.core.send_event(BusEvent::PeerRefused {
                    member: self.member.member.clone(),
                    reason,
                    owner,
                    before_seal,
                });
            }
            _ => tracing::debug!(
                member = %self.member.member,
                reason = reason.as_str(),
                before_seal,
                "{PEER_REFUSAL_LOG}"
            ),
        }
        false
    }
}

/// The phase of a refusal: after the seal of the bound record. A refusal
/// with no record is before the seal.
fn after_seal(process: Option<&Arc<PeerProcess>>) -> bool {
    process.is_some_and(|process| process.is_sealed())
}

/// What the read of step 5 found, on the blocking thread. The learn step
/// runs after it on the async side, only when the request is still in its
/// time limit and its token is still live (review of PR #597, P3-1).
struct OwnerRead {
    /// The lookup over the candidates.
    owner: std::io::Result<Option<ProcessIdentity>>,
    /// The read of the process table that gave the candidates (empty in
    /// `Bound`: the candidates need no table there).
    all: Vec<ProcessFacts>,
    /// The record was `Learning` at the read.
    learning: bool,
    /// The candidates of the lookup.
    candidates: Vec<ProcessIdentity>,
}

/// #431: the steps 2 to 5 of `docs/design-agent-identity.md`, section 7.1,
/// for a request with a valid token. `true` when the request passes. Each
/// error, time limit or unknown state refuses (fail closed). A refusal after
/// a revoke during a wait is the `404` of an unknown token, with no warning
/// and no event.
async fn check_peer(check: PeerCheck<'_>, connection: Option<&Connection>) -> bool {
    // Each request with a valid token comes through a connection of
    // `serve`, which gives its addresses. A request with no address cannot
    // be checked.
    let Some((connection, client, server)) =
        connection.and_then(|c| Some((c, c.client?, c.server?)))
    else {
        return check.refuse(None, PeerRefusal::Unknown, RefusedOwner::Unknown);
    };
    // Step 2: the cache of the pair (connection, bound identity).
    if let Some(process) = check.slot.bound()
        && let PeerState::Bound(identity) = process.state()
        && connection.proved(identity)
    {
        return true;
    }
    // Step 3: a place, then the bind, both before one deadline.
    let deadline = Instant::now() + check.limits.bind_wait;
    let Some(_place) = check
        .core
        .peer_place(check.slot, check.limits.peer_pending, deadline)
        .await
    else {
        let process = check.slot.bound();
        return check.refuse(
            process.as_ref(),
            PeerRefusal::Unknown,
            RefusedOwner::Unknown,
        );
    };
    let Some(process) = check.slot.wait_bound(deadline).await else {
        if !check.token_still_live() {
            return false;
        }
        return check.refuse(None, PeerRefusal::NotBound, RefusedOwner::Unknown);
    };
    if !check.token_still_live() {
        tracing::debug!(member = %check.member.member, "a bus token ended during the bind wait");
        return false;
    }
    // Step 4: the bound process lives with its start time.
    let alive = match process.state() {
        PeerState::Bound(identity) => identity,
        PeerState::Learning => process.leader(),
    };
    if platform::check(&alive) != IdentityCheck::Same {
        return check.refuse(Some(&process), PeerRefusal::Gone, RefusedOwner::Unknown);
    }
    // Step 5: the owner of the client end, on a blocking thread, with a
    // limit. The time limit does not stop the thread; the read is bounded,
    // and the thread changes nothing: the learn step runs here.
    let lookup = Arc::clone(&check.lookup);
    let task_process = Arc::clone(&process);
    let task = tokio::task::spawn_blocking(move || {
        read_owner(lookup.as_ref(), &task_process, client, server)
    });
    let read = tokio::time::timeout(check.limits.lookup, task).await;
    if !check.token_still_live() {
        tracing::debug!(member = %check.member.member, "a bus token ended during the lookup");
        return false;
    }
    // A panic of the lookup, or the time limit: cannot tell.
    let Ok(Ok(read)) = read else {
        return check.refuse(Some(&process), PeerRefusal::Unknown, RefusedOwner::Unknown);
    };
    match read.owner {
        Err(_) => check.refuse(Some(&process), PeerRefusal::Unknown, RefusedOwner::Unknown),
        Ok(Some(owner)) => {
            // The read of the table is not atomic: the leader must still be
            // the same process after it, so that a child of a new process
            // with the pid of the leader is not taken (as
            // `platform::children_of` checks the parent after its read).
            if read.learning && platform::check(&process.leader()) != IdentityCheck::Same {
                return check.refuse(Some(&process), PeerRefusal::Gone, RefusedOwner::Unknown);
            }
            // A new bind of the slot (the #490 retry) can come between the
            // read of the slot and here: the proof is for the process that
            // the slot holds now only.
            if !check
                .slot
                .bound()
                .is_some_and(|now| Arc::ptr_eq(&now, &process))
            {
                return check.refuse(Some(&process), PeerRefusal::Gone, RefusedOwner::Unknown);
            }
            // The learn step, with the same read of the table as the
            // candidates. A request passes only when `learn` gives `true`.
            if !process.learn(owner, &read.all) {
                // Another owner was learned first (the owner is the leader or
                // one of its direct children).
                return check.refuse(
                    Some(&process),
                    PeerRefusal::OtherProcess,
                    RefusedOwner::InTree,
                );
            }
            connection.keep_proof(owner);
            true
        }
        // No candidate holds the client end. Only the first such refusal of
        // the slot, record and phase reads each process for the class
        // (review of PR #597, P2-1): a loop of requests with a copy of a
        // token cannot make a read of each process for each request. Each
        // later one looks only in the tree of the member (review round 2,
        // P1-1), so a refusal of the CLI itself (a shim, a process of its
        // commands) still gets the class "in the tree", its report and the
        // mark after a first refusal of another class.
        Ok(None) => {
            let phase = after_seal(Some(&process));
            let wide =
                check
                    .core
                    .claim_report(check.slot, Some(&process), phase, ReportKey::WideRead);
            // After the report "in the tree" of the phase, the lookup of the
            // tree can change nothing: the slot has the mark, and the report
            // was sent (review round 3 of PR #597, P3-3).
            if !wide
                && check.core.has_report(
                    check.slot,
                    Some(&process),
                    phase,
                    ReportKey::Class(RefusedOwner::InTree),
                )
            {
                return check.finish_refusal(
                    Some(&process),
                    PeerRefusal::OtherProcess,
                    None,
                    false,
                );
            }
            let lookup = Arc::clone(&check.lookup);
            let task_process = Arc::clone(&process);
            let candidates = read.candidates;
            let task = tokio::task::spawn_blocking(move || {
                if wide {
                    Some(classify_owner(
                        lookup.as_ref(),
                        &task_process,
                        client,
                        server,
                    ))
                } else {
                    tree_owner(lookup.as_ref(), &task_process, &candidates, client, server)
                }
            });
            let owner = match tokio::time::timeout(check.limits.lookup, task).await {
                Ok(Ok(owner)) => owner,
                // A panic or the time limit: cannot tell.
                Ok(Err(_)) | Err(_) => Some(RefusedOwner::Unknown),
            };
            if !check.token_still_live() {
                return false;
            }
            match owner {
                Some(owner) => check.refuse(Some(&process), PeerRefusal::OtherProcess, owner),
                None => {
                    check.finish_refusal(Some(&process), PeerRefusal::OtherProcess, None, false)
                }
            }
        }
    }
}

/// #431: the read of step 5, on a blocking thread. It reads the process
/// table one time, and only while the state is `Learning` (in `Bound` the
/// candidates need no table), and gives the candidates of that read to the
/// lookup. It changes nothing: [`check_peer`] gives the owner and the same
/// read to `learn`. An owner of the wider lookup of [`classify_owner`] never
/// goes to `learn`.
fn read_owner(
    lookup: &dyn PeerLookup,
    process: &PeerProcess,
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> OwnerRead {
    let learning = process.state() == PeerState::Learning;
    let all = if learning {
        platform::all_processes()
    } else {
        Vec::new()
    };
    let candidates = process.candidates(&all);
    OwnerRead {
        owner: lookup.owner(&candidates, client, server),
        all,
        learning,
        candidates,
    }
}

/// #431: the most processes of the tree of a member that [`tree_owner`]
/// reads. A tree with more processes is cut: a process past the limit is
/// not found, and its refusal stays with no class.
const MAX_TREE_PROCESSES: usize = 256;

/// #431 (review round 2 of PR #597, P1-1): `Some(InTree)` when a process of
/// the tree of the member holds the client end: the leader, the bound
/// identity or a descendant of one of them, not in `candidates` (the lookup
/// of the candidates found nothing). `Some(Unknown)` for an error of the lookup
/// (cannot tell, as in design section 7.5). `None` when no process of the
/// tree holds it, or the tree has no process besides the roots and the
/// candidates (then it does no lookup). It reads the children of each
/// process of the tree (`platform::children_of`), at most
/// [`MAX_TREE_PROCESSES`], and not each process of the system. On macOS
/// that is one call of the system for each process of the tree. On Linux
/// and Windows `platform::children_of` reads the whole process table at
/// each call: R1 there (issue 9) must walk one read with
/// `platform::descendants_in`.
fn tree_owner(
    lookup: &dyn PeerLookup,
    process: &PeerProcess,
    candidates: &[ProcessIdentity],
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> Option<RefusedOwner> {
    let mut roots = vec![process.leader()];
    if let PeerState::Bound(identity) = process.state()
        && identity != process.leader()
    {
        roots.push(identity);
    }
    // The roots are in the set: the leader is in the tree also when the
    // record is bound to a learned child, and then it is no candidate
    // (review round 3 of PR #597, P3-1).
    let mut tree = roots;
    let mut index = 0;
    while let Some(parent) = tree.get(index).copied() {
        index += 1;
        for child in platform::children_of(&parent) {
            if tree.len() >= MAX_TREE_PROCESSES {
                break;
            }
            if !tree.contains(&child) {
                tree.push(child);
            }
        }
    }
    tree.retain(|identity| !candidates.contains(identity));
    if tree.is_empty() {
        return None;
    }
    match lookup.owner(&tree, client, server) {
        Ok(Some(_)) => Some(RefusedOwner::InTree),
        Ok(None) => None,
        Err(_) => Some(RefusedOwner::Unknown),
    }
}

/// #431: the class of the owner of a refused connection, for the message
/// only (design section 7.5), for the first refusal of a slot, record and
/// phase only. It looks up the owner among each process that the app can
/// read (a new read of the table), then compares it with the tree of the
/// bound identity and of the leader. No owner (a client that closed, a
/// process of another user) or an error is [`RefusedOwner::Unknown`]: the
/// lookup of the candidates alone cannot prove the class "other".
fn classify_owner(
    lookup: &dyn PeerLookup,
    process: &PeerProcess,
    client: SocketAddrV4,
    server: SocketAddrV4,
) -> RefusedOwner {
    let all = platform::all_processes();
    let identities: Vec<ProcessIdentity> = all.iter().map(ProcessFacts::identity).collect();
    let Ok(Some(owner)) = lookup.owner(&identities, client, server) else {
        return RefusedOwner::Unknown;
    };
    let mut roots = vec![process.leader()];
    if let PeerState::Bound(identity) = process.state()
        && identity != process.leader()
    {
        roots.push(identity);
    }
    let in_tree = roots
        .iter()
        .any(|root| *root == owner || platform::descendants_in(&all, root).contains(&owner));
    if in_tree {
        RefusedOwner::InTree
    } else {
        RefusedOwner::Other
    }
}

/// The request that `rmcp` gets: the path `/mcp` with no token and no
/// query, the method, the version, the headers and the body, and the member
/// of the token as the only extension.
fn mcp_request(parts: http::request::Parts, body: Body, member: MemberRef) -> Request {
    let mut inner = Request::new(body);
    *inner.method_mut() = parts.method;
    *inner.uri_mut() = Uri::from_static(MCP_PATH);
    *inner.version_mut() = parts.version;
    *inner.headers_mut() = parts.headers;
    inner.extensions_mut().insert(member);
    inner
}

/// `true` when the request has exactly one `Host` header, with the value
/// `127.0.0.1:<port>` or `localhost:<port>`, and a request target with no
/// authority (`POST http://...` is refused).
fn host_is_allowed(uri: &Uri, headers: &HeaderMap, port: u16) -> bool {
    if uri.authority().is_some() {
        return false;
    }
    let mut hosts = headers.get_all(http::header::HOST).iter();
    let (Some(host), None) = (hosts.next(), hosts.next()) else {
        return false;
    };
    let Ok(host) = host.to_str() else {
        return false;
    };
    allowed_hosts(port)
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(host))
}

/// The MCP handler of `rmcp`. One value for each request.
#[derive(Clone)]
struct BusHandler {
    core: Arc<BusCore>,
}

/// The `rmcp` form of a tool. A tool of [`tools::LARGE_RESULT_TOOLS`] gets
/// the `_meta` keys that raise the output limit of a CLI for it to
/// [`tools::MAX_RESULT_BYTES`] (issue #415). The drivers know the keys.
fn rmcp_tool(spec: ToolSpec) -> Tool {
    let schema = match spec.input_schema {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let large = tools::LARGE_RESULT_TOOLS.contains(&spec.name);
    let tool = Tool::new(spec.name, spec.description, schema);
    if large {
        tool.with_meta(MetaObject(crate::drivers::large_result_tool_meta(
            tools::MAX_RESULT_BYTES,
        )))
    } else {
        tool
    }
}

/// The member of a request from the HTTP layer. Refuses a request whose path
/// is not exactly `/mcp`: the layer then gave `rmcp` more than it must.
fn member_of(context: &RequestContext<RoleServer>) -> Result<MemberRef, ErrorData> {
    let parts = context
        .extensions
        .get::<http::request::Parts>()
        .ok_or_else(|| ErrorData::internal_error("the request has no HTTP parts", None))?;
    member_of_parts(parts)
}

/// [`member_of`] for the parts of the HTTP request.
fn member_of_parts(parts: &http::request::Parts) -> Result<MemberRef, ErrorData> {
    if parts.uri != MCP_PATH {
        return Err(ErrorData::internal_error(
            "the request has the wrong path",
            None,
        ));
    }
    parts
        .extensions
        .get::<MemberRef>()
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("the request has no member", None))
}

impl ServerHandler for BusHandler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        // The tools of the member: the moderator gets more
        // (`docs/design-m2.md`, section 8).
        let member = member_of(&context)?;
        Ok(ListToolsResult::with_all_items(
            tools::tool_specs_of(&self.core.store, &member)
                .await
                .into_iter()
                .map(rmcp_tool)
                .collect(),
        ))
    }

    /// Only for the check of the `Mcp-Param-*` headers of `rmcp`: it gives
    /// each tool. A call of a moderator tool checks the member itself.
    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::tool_specs()
            .into_iter()
            .find(|spec| spec.name == name)
            .map(rmcp_tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let member = member_of(&context)?;
        let args = request.arguments.map_or(Value::Null, Value::Object);
        // A stop ends the tool at once, so that no task of it stays. When the
        // HTTP request ends first (a `408`, or the client closed the
        // connection), `rmcp` cancels `context.ct`: the tool ends too, so a
        // member never has more tools at work than `MAX_MEMBER_REQUESTS`.
        let mut stop = self.core.stopped.subscribe();
        let outcome = tokio::select! {
            biased;
            () = stopped(&mut stop) => Err(ToolError::new("the room stopped")),
            () = context.ct.cancelled() => Err(ToolError::new("the request ended")),
            outcome = self.core.call(&member, &request.name, args) => outcome,
        };
        let result = match outcome {
            // One text block with the JSON, and no `structuredContent`: the
            // tools have no output schema, so the MCP specification does not
            // require it, and each CLI gives the model one form only. A
            // second copy would double the answer (issue #415).
            Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.message)]),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

/// The bus tools of the gate (`docs/design-m5.md`, section 7), over HTTP
/// with the real hub. It uses the helpers of `tests`.
#[cfg(test)]
mod gate_tests;

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Mutex as StdMutex;

    use rmcp::RoleClient;
    use rmcp::ServiceExt;
    use rmcp::model::JsonObject;
    use rmcp::service::RunningService;
    use rmcp::transport::StreamableHttpClientTransport;
    use serde_json::json;
    use tokio::sync::oneshot;

    use super::*;
    use crate::bus_mcp::tools::testing::{Fixture, answer_posts, hub, receipt_for};
    use crate::hub::{HubCommand, HubError, PostOrigin};
    use crate::model::MessageDraft;

    type Seen = Arc<StdMutex<Vec<(PostOrigin, MessageDraft)>>>;

    /// #431, issue #563: the peer check of the bus, with a fake lookup.
    mod peer;

    /// A server on a fixture, with a hub that answers each post with the
    /// seq 7 and the names of `to`. The body `closed` gets `RoomClosed`.
    async fn server(fixture: &Fixture) -> (Arc<BusServer>, Seen) {
        let (hub, rx) = hub();
        let seen = answer_posts(rx, |draft| {
            if draft.body == "closed" {
                return Err(HubError::RoomClosed);
            }
            Ok(receipt_for(7, draft))
        });
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        (bus, seen)
    }

    /// The token of a URL.
    fn token_of(url: &BusUrl) -> String {
        url.expose().rsplit('/').next().unwrap().to_owned()
    }

    pub(super) fn object(value: Value) -> JsonObject {
        value.as_object().unwrap().clone()
    }

    pub(super) async fn connect(url: &BusUrl) -> RunningService<RoleClient, ()> {
        ().serve(StreamableHttpClientTransport::from_uri(
            url.expose().to_owned(),
        ))
        .await
        .unwrap()
    }

    pub(super) async fn call_tool(
        client: &RunningService<RoleClient, ()>,
        name: &'static str,
        args: Value,
    ) -> CallToolResult {
        client
            .call_tool(CallToolRequestParams::new(name).with_arguments(object(args)))
            .await
            .unwrap()
    }

    /// The JSON of a result that is not a tool error: the one text block.
    /// The result has no `structuredContent` (issue #415).
    pub(super) fn json_of(result: &CallToolResult) -> Value {
        assert_eq!(result.structured_content, None);
        assert_eq!(result.content.len(), 1);
        serde_json::from_str(&text(result)).unwrap()
    }

    /// The text of the first content block.
    pub(super) fn text(result: &CallToolResult) -> String {
        serde_json::to_value(result).unwrap()["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn initialize_body() -> String {
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}})
        .to_string()
    }

    /// A POST of an `initialize` request with plain HTTP.
    fn initialize(client: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
        client
            .post(url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(initialize_body())
    }

    /// Issue #415: `tools/list` gives `members` and `read_log` the `_meta`
    /// of the drivers for the result limit, and no other tool. The answer of
    /// `members(prompts: true)` with 64 KiB of prompts of each content kind
    /// is one text block, and its text fits in the result limit.
    #[tokio::test]
    async fn a_large_members_answer_is_one_text_block_in_the_result_limit() {
        use crate::model::MAX_ROSTER_PROMPT_BYTES;

        for (kind, c) in [("ascii", 'x'), ("line ends", '\n'), ("quotes", '"')] {
            let prompt: String = std::iter::repeat_n(c, MAX_ROSTER_PROMPT_BYTES / 2).collect();
            let fixture = Fixture::with_prompts(&[("impl", &prompt), ("reviewer", &prompt)]).await;
            let (bus, _seen) = server(&fixture).await;
            let lead = fixture.moderator.clone().unwrap();
            let url = bus.issue_bound(&fixture.member_ref(&lead)).unwrap();
            let client = connect(&url).await;

            let listed = client.list_all_tools().await.unwrap();
            assert_eq!(listed.len(), tools::MODERATOR_TOOL_NAMES.len());
            let meta = crate::drivers::large_result_tool_meta(tools::MAX_RESULT_BYTES);
            assert!(!meta.is_empty());
            for tool in &listed {
                let large = tools::LARGE_RESULT_TOOLS.contains(&tool.name.as_ref());
                assert_eq!(
                    tool.meta.as_ref().map(|meta| meta.0.clone()),
                    large.then(|| meta.clone()),
                    "{}",
                    tool.name
                );
            }

            let result = call_tool(&client, "members", json!({"prompts": true})).await;
            assert_eq!(result.is_error, Some(false));
            let rows = json_of(&result)["members"].as_array().unwrap().clone();
            assert_eq!(rows[1]["prompt"], json!(prompt));
            // The CLI gives the model the text of the block. On the wire
            // the text is a JSON string, so it is escaped one more time.
            let size = text(&result).len();
            let wire = serde_json::to_string(&result).unwrap().len();
            println!(
                "members(prompts: true) over HTTP, {kind}: text {size} bytes, result {wire} bytes"
            );
            assert!(size <= tools::MAX_RESULT_BYTES, "{kind}: {size}");
            client.cancel().await.unwrap();
        }
    }

    #[tokio::test]
    async fn initialize_list_and_each_tool_work_over_http() {
        let mut fixture = Fixture::new().await;
        let (h, i) = (fixture.human.clone(), fixture.implementer.clone());
        fixture
            .append(&h, &[&i], crate::model::MessageKind::Task, "build it", None)
            .await;
        let (bus, seen) = server(&fixture).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let client = connect(&url).await;

        let info = client.peer_info().unwrap();
        assert_eq!(info.server_info.as_ref().unwrap().name, SERVER_NAME);
        assert!(info.capabilities.tools.is_some());

        // `tools/list`: the three tools with the schemas of design 5.2.
        let listed = client.list_all_tools().await.unwrap();
        let specs = tools::tool_specs();
        assert_eq!(listed.len(), 3);
        for (tool, spec) in listed.iter().zip(&specs) {
            assert_eq!(tool.name, spec.name);
            assert_eq!(tool.description.as_deref(), Some(spec.description));
            assert_eq!(
                Value::Object((*tool.input_schema).clone()),
                spec.input_schema
            );
        }

        let sent = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "review"}),
        )
        .await;
        assert_eq!(sent.is_error, Some(false));
        let expected = json!({"seq": 7, "delivered_to": ["reviewer"], "to_human": false});
        assert_eq!(json_of(&sent), expected);
        assert_eq!(
            serde_json::from_str::<Value>(&text(&sent)).unwrap(),
            expected
        );
        assert_eq!(
            seen.lock().unwrap()[0].0,
            PostOrigin::Member(fixture.implementer.id.clone())
        );
        // `to_human` comes from the receipt of the hub.
        let to_human = call_tool(&client, "send", json!({"to": ["human"], "body": "done"})).await;
        assert_eq!(
            json_of(&to_human),
            json!({"seq": 7, "delivered_to": [], "to_human": true})
        );

        let members = call_tool(&client, "members", json!({})).await;
        assert_eq!(members.is_error, Some(false));
        let names: Vec<String> = json_of(&members)["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["human", "impl", "reviewer"]);

        let log = call_tool(&client, "read_log", json!({"limit": 5})).await;
        assert_eq!(log.is_error, Some(false));
        assert_eq!(json_of(&log)["messages"][0]["body"], json!("build it"));

        // Tool errors are results with `isError: true` and the text.
        let refused = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "x", "from": "reviewer"}),
        )
        .await;
        assert_eq!(refused.is_error, Some(true));
        assert!(
            text(&refused).starts_with("invalid arguments: unknown field `from`"),
            "{}",
            text(&refused)
        );
        let closed = call_tool(
            &client,
            "send",
            json!({"to": ["reviewer"], "body": "closed"}),
        )
        .await;
        assert_eq!(closed.is_error, Some(true));
        assert_eq!(text(&closed), HubError::RoomClosed.to_string());
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "the refused call reached no hub"
        );

        client.cancel().await.unwrap();
        bus.stop().await;
    }

    #[tokio::test]
    async fn two_members_with_two_urls_send_as_themselves() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let implementer = connect(
            &bus.issue_bound(&fixture.member_ref(&fixture.implementer))
                .unwrap(),
        )
        .await;
        let reviewer = connect(
            &bus.issue_bound(&fixture.member_ref(&fixture.reviewer))
                .unwrap(),
        )
        .await;
        let (a, b) = tokio::join!(
            call_tool(
                &implementer,
                "send",
                json!({"to": ["reviewer"], "body": "from impl"})
            ),
            call_tool(
                &reviewer,
                "send",
                json!({"to": ["impl"], "body": "from reviewer"})
            ),
        );
        assert_eq!(a.is_error, Some(false));
        assert_eq!(b.is_error, Some(false));
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        for (origin, draft) in seen {
            let expected = match draft.body.as_str() {
                "from impl" => &fixture.implementer.id,
                "from reviewer" => &fixture.reviewer.id,
                other => panic!("unexpected body {other}"),
            };
            assert_eq!(origin, PostOrigin::Member(expected.clone()));
        }
        implementer.cancel().await.unwrap();
        reviewer.cancel().await.unwrap();
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_request_with_no_valid_token_gets_404_with_an_empty_body() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let member = fixture.member_ref(&fixture.implementer);
        let first = bus.issue_bound(&member).unwrap();
        let second = bus.issue_bound(&member).unwrap();
        let other = bus
            .issue_bound(&fixture.member_ref(&fixture.reviewer))
            .unwrap();
        bus.revoke(&fixture.reviewer.id);
        let base = format!("http://{}", bus.local_addr());
        let unknown = format!("{base}/mcp/{}", "0".repeat(64));
        let client = reqwest::Client::new();
        for url in [
            first.expose().to_owned(),
            other.expose().to_owned(),
            unknown,
            format!("{base}/mcp/"),
            format!("{base}/mcp"),
            format!("{base}/"),
            format!("{base}/mcp/{}/x", token_of(&second)),
            format!("{base}/MCP/{}", token_of(&second)),
        ] {
            for method in [
                reqwest::Method::POST,
                reqwest::Method::GET,
                reqwest::Method::OPTIONS,
            ] {
                let response = client
                    .request(method.clone(), &url)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header("origin", "http://evil.example")
                    .body(initialize_body())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method}");
                assert!(
                    response
                        .headers()
                        .get("access-control-allow-origin")
                        .is_none()
                );
                assert_eq!(
                    response.text().await.unwrap(),
                    "",
                    "a 404 gives no information"
                );
            }
        }
        // The MCP client cannot connect with a revoked token.
        let revoked = ().serve(StreamableHttpClientTransport::from_uri(
            first.expose().to_owned(),
        ));
        assert!(revoked.await.is_err());
        // The current token works.
        let response = initialize(&client, second.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn the_server_listens_on_loopback_and_sends_no_cors_header() {
        let fixture = Fixture::new().await;
        let (bus, _seen) = server(&fixture).await;
        assert_eq!(
            bus.local_addr().ip(),
            std::net::IpAddr::from(Ipv4Addr::LOCALHOST)
        );
        assert_ne!(bus.port(), 0);
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        assert!(
            url.expose()
                .starts_with(&format!("http://127.0.0.1:{}/mcp/", bus.port()))
        );
        let client = reqwest::Client::new();
        let response = initialize(&client, url.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .keys()
                .all(|name| !name.as_str().starts_with("access-control-")),
            "{:?}",
            response.headers()
        );
        assert!(response.text().await.unwrap().contains("\"room\""));
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_browser_request_gets_403_also_with_a_valid_token() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let port = bus.port();
        let client = reqwest::Client::new();
        // A web page sends `Origin`. A page that uses DNS rebinding sends its
        // own host name.
        let cases: Vec<(&str, String)> = vec![
            ("origin", "http://evil.example".to_owned()),
            ("origin", format!("http://127.0.0.1:{port}")),
            ("origin", "null".to_owned()),
            ("host", format!("evil.example:{port}")),
            ("host", "127.0.0.1".to_owned()),
            ("host", format!("127.0.0.1:{}", port.wrapping_add(1))),
        ];
        for (name, value) in cases {
            let response = initialize(&client, url.expose())
                .header(name, value.as_str())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{name}: {value}");
            assert!(
                response
                    .headers()
                    .get("access-control-allow-origin")
                    .is_none()
            );
            assert_eq!(response.text().await.unwrap(), "");
        }
        // `localhost` with the port is a loopback name.
        let response = initialize(&client, url.expose())
            .header("host", format!("localhost:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_request_over_the_size_limit_gets_413() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "send", "arguments": {"to": ["reviewer"],
                                          "body": "x".repeat(MAX_REQUEST_BYTES)}}})
        .to_string();
        let response = reqwest::Client::new()
            .post(url.expose())
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    /// Waits until `check` is true, for at most 5 s.
    async fn eventually(mut check: impl FnMut() -> bool) -> bool {
        for _ in 0..500 {
            if check() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        check()
    }

    /// Waits until `check` is true, for at most `limit`.
    async fn eventually_within(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
        let end = tokio::time::Instant::now() + limit;
        while tokio::time::Instant::now() < end {
            if check() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        check()
    }

    async fn refuses_connections(addr: SocketAddr) -> bool {
        for _ in 0..500 {
            match tokio::net::TcpStream::connect(addr).await {
                Err(_) => return true,
                // An abortive close leaves no port in `TIME_WAIT`. The
                // option fails on a socket that the server reset already:
                // that socket needs no close.
                Ok(stream) => {
                    let _ = stream.set_zero_linger();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn alive_tasks() -> usize {
        tokio::runtime::Handle::current()
            .metrics()
            .num_alive_tasks()
    }

    #[tokio::test]
    async fn stop_ends_the_server_and_each_task_and_can_run_two_times() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let before = alive_tasks();
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        let addr = bus.local_addr();
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let client = reqwest::Client::new();
        let response = initialize(&client, url.expose()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(bus.is_running());

        bus.stop().await;
        assert!(!bus.is_running());
        assert_eq!(bus.resolve(&url), None, "stop revokes each token");
        // A kept-alive connection of the client gets no answer either.
        match initialize(&client, url.expose()).send().await {
            Err(_) => {}
            Ok(response) => assert_eq!(response.status(), StatusCode::NOT_FOUND),
        }
        drop(client);
        assert!(refuses_connections(addr).await);
        assert!(
            eventually(|| alive_tasks() <= before).await,
            "{} tasks, {before} before",
            alive_tasks()
        );
        bus.stop().await;
        assert!(!bus.is_running());
    }

    #[tokio::test]
    async fn a_drop_of_the_last_handle_ends_the_server() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let before = alive_tasks();
        let bus = BusServer::start(hub, fixture.store.clone()).await.unwrap();
        let addr = bus.local_addr();
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let client = connect(&url).await;
        let other = Arc::clone(&bus);
        drop(bus);
        // One handle is left: the server still serves.
        assert!(client.list_all_tools().await.is_ok());
        drop(other);
        assert!(refuses_connections(addr).await);
        assert!(client.list_all_tools().await.is_err());
        drop(client);
        assert!(
            eventually(|| alive_tasks() <= before).await,
            "{} tasks, {before} before",
            alive_tasks()
        );
    }

    /// A server with these limits and a hub that keeps each command and
    /// never answers. The hub task exists before the server starts.
    async fn quiet_server(fixture: &Fixture, limits: Limits) -> Arc<BusServer> {
        let (hub, mut rx) = hub();
        tokio::spawn(async move {
            let mut kept = Vec::new();
            while let Some(command) = rx.recv().await {
                kept.push(command);
            }
        });
        BusServer::start_with(hub, fixture.store.clone(), 0, limits, os_peer_check())
            .await
            .unwrap()
    }

    /// Short connection limits that a test can wait for, and a long grace, so
    /// that a stop that waits for the grace is slow. The request limit is
    /// long: a valid request does store reads, and a loaded machine can make
    /// them slow. Only the test of the request limit makes it short.
    const TEST_LIMITS: Limits = Limits {
        first_head: Duration::from_millis(300),
        idle: Duration::from_millis(1500),
        request: Duration::from_secs(10),
        connections: 64,
        member_requests: 4,
        stop_grace: Duration::from_secs(30),
        pressure_log: Duration::from_millis(400),
        ..Limits::DEFAULT
    };

    /// Limits with no time limit that ends during a test.
    const LONG_LIMITS: Limits = Limits {
        first_head: Duration::from_secs(30),
        idle: Duration::from_secs(30),
        request: Duration::from_secs(30),
        ..TEST_LIMITS
    };

    /// The head of a raw HTTP request to `path` on the server.
    fn head(bus: &BusServer, path: &str, body_bytes: usize) -> String {
        format!(
            "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{}\r\ncontent-type: application/json\r\n\
             accept: application/json, text/event-stream\r\ncontent-length: {body_bytes}\r\n\r\n",
            bus.port()
        )
    }

    /// The path of a URL.
    fn path_of(url: &BusUrl) -> String {
        format!("/mcp/{}", token_of(url))
    }

    /// A test client connection. Its close is abortive (zero linger), so
    /// that it leaves no port in `TIME_WAIT` on the machine.
    async fn connect_raw(addr: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect(addr).await.unwrap();
        // It fails on a socket that the server reset already.
        let _ = stream.set_zero_linger();
        stream
    }

    async fn raw(bus: &BusServer, text: &str) -> TcpStream {
        use tokio::io::AsyncWriteExt as _;
        let mut stream = connect_raw(bus.local_addr()).await;
        stream.write_all(text.as_bytes()).await.unwrap();
        stream
    }

    /// Reads until the server closes the connection. `None` when it is still
    /// open after `limit`.
    async fn read_until_closed(stream: &mut TcpStream, limit: Duration) -> Option<String> {
        use tokio::io::AsyncReadExt as _;
        let mut bytes = Vec::new();
        match tokio::time::timeout(limit, stream.read_to_end(&mut bytes)).await {
            Err(_) => None,
            // A reset also closes the connection.
            Ok(_) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        }
    }

    /// Reads one response with a `content-length`. Returns the head (in
    /// lower case) and the body.
    async fn read_response(stream: &mut TcpStream) -> (String, String) {
        use tokio::io::AsyncReadExt as _;
        let mut bytes = Vec::new();
        let mut byte = [0_u8; 1];
        while !bytes.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            bytes.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&bytes).to_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .map_or(0, |value| value.trim().parse().unwrap());
        let mut body = vec![0_u8; length];
        stream.read_exact(&mut body).await.unwrap();
        (head, String::from_utf8_lossy(&body).into_owned())
    }

    /// A `tools/call` as one raw request.
    fn tool_request(bus: &BusServer, url: &BusUrl, tool: &str, args: Value) -> String {
        let body = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": tool, "arguments": args}})
        .to_string();
        format!("{}{body}", head(bus, &path_of(url), body.len()))
    }

    fn send_request(bus: &BusServer, url: &BusUrl) -> String {
        tool_request(bus, url, "send", json!({"to": ["reviewer"], "body": "x"}))
    }

    /// A request with a full head and the start of a body of 500 bytes.
    fn half_body(bus: &BusServer, url: &BusUrl) -> String {
        format!("{}{{\"js", head(bus, &path_of(url), 500))
    }

    /// Writes `text` again and again until a write fails. `false` when no
    /// write failed after `limit`.
    async fn write_until_refused(stream: TcpStream, text: String, limit: Duration) -> bool {
        use tokio::io::AsyncWriteExt as _;
        let (_read, mut write) = stream.into_split();
        let writes = async {
            loop {
                if write.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
            }
        };
        tokio::time::timeout(limit, writes).await.is_ok()
    }

    #[tokio::test]
    async fn each_method_other_than_post_gets_405_from_the_bus() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let client = reqwest::Client::new();
        for method in ["GET", "HEAD", "DELETE", "PUT", "PATCH", "OPTIONS"] {
            let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let response = client
                .request(method.clone(), url.expose())
                .header("accept", "application/json, text/event-stream")
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method}"
            );
            assert_eq!(response.headers()["allow"], "POST");
            assert_eq!(response.headers()["connection"], "close");
            assert_eq!(response.text().await.unwrap(), "", "{method}");
        }
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_host_that_is_not_exactly_one_loopback_host_gets_403() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let path = path_of(&url);
        let port = bus.port();
        let good = format!("host: 127.0.0.1:{port}\r\n");
        let rest = "content-type: application/json\r\n\
                    accept: application/json, text/event-stream\r\ncontent-length: 2\r\n\r\n{}";
        for (target, hosts) in [
            (path.clone(), String::new()),
            (path.clone(), format!("{good}{good}")),
            (path.clone(), format!("{good}host: evil.example:{port}\r\n")),
            (format!("http://evil.example{path}"), good.clone()),
            (format!("http://127.0.0.1:{port}{path}"), good.clone()),
            (format!("http://127.0.0.1:{port}{path}"), String::new()),
        ] {
            let mut stream = raw(&bus, &format!("POST {target} HTTP/1.1\r\n{hosts}{rest}")).await;
            let answer = read_until_closed(&mut stream, Duration::from_secs(5))
                .await
                .unwrap();
            assert!(
                answer.starts_with("HTTP/1.1 403"),
                "{target} {hosts:?}: {answer}"
            );
        }
        assert!(seen.lock().unwrap().is_empty());
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_new_connection_must_send_its_first_head_in_time() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, TEST_LIMITS).await;
        let start = tokio::time::Instant::now();
        // No token is necessary for this.
        let mut silent = raw(&bus, "").await;
        let mut half = raw(&bus, "POST /mcp/x HTTP/1.1\r\nhost: 127.0.0.1\r\n").await;
        for stream in [&mut silent, &mut half] {
            assert_eq!(
                read_until_closed(stream, Duration::from_secs(5)).await,
                Some(String::new())
            );
        }
        let waited = start.elapsed();
        // The limit of a new connection, not the idle limit.
        assert!(waited >= TEST_LIMITS.first_head, "{waited:?}");
        assert!(waited < TEST_LIMITS.idle, "{waited:?}");
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_proven_connection_gets_the_longer_idle_limit() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, TEST_LIMITS).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let members = tool_request(&bus, &url, "members", json!({}));
        let mut stream = raw(&bus, &members).await;
        let (head, body) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(body.contains("reviewer"), "{body}");
        // Idle for two times the limit of a new connection: still open.
        tokio::time::sleep(TEST_LIMITS.first_head * 2).await;
        {
            use tokio::io::AsyncWriteExt as _;
            stream.write_all(members.as_bytes()).await.unwrap();
        }
        let (head, _) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        // The idle limit then closes it.
        let start = tokio::time::Instant::now();
        assert_eq!(
            read_until_closed(&mut stream, Duration::from_secs(5)).await,
            Some(String::new())
        );
        assert!(start.elapsed() >= TEST_LIMITS.idle - Duration::from_millis(100));
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_request_with_no_valid_token_closes_its_connection() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, LONG_LIMITS).await;
        let bad = head(&bus, &format!("/mcp/{}", "0".repeat(64)), 0);
        // Two requests on one connection: the first answer closes it.
        let mut stream = raw(&bus, &format!("{bad}{bad}")).await;
        let answer = read_until_closed(&mut stream, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        assert!(
            answer.to_lowercase().contains("connection: close"),
            "{answer}"
        );
        assert_eq!(answer.matches("HTTP/1.1").count(), 1, "{answer}");
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_pipeline_that_is_not_read_is_closed() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, TEST_LIMITS).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        // With a bad token: the first `404` closes the connection.
        let bad = head(&bus, &format!("/mcp/{}", "0".repeat(64)), 0);
        let stream = connect_raw(bus.local_addr()).await;
        assert!(write_until_refused(stream, bad.repeat(100), Duration::from_secs(5)).await);
        // With a valid token: the answers fill the socket, and the idle
        // limit closes the connection. The limit of the test is long: the
        // loopback socket of Windows takes megabytes before a write waits,
        // and each answer needs a read of the database, which is slow while
        // each other test runs.
        let members = tool_request(&bus, &url, "members", json!({}));
        let stream = connect_raw(bus.local_addr()).await;
        assert!(write_until_refused(stream, members.repeat(50), Duration::from_secs(90)).await);
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_slow_body_gets_408_after_the_request_limit() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            request: Duration::from_millis(600),
            ..TEST_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let start = tokio::time::Instant::now();
        let mut stream = raw(&bus, &half_body(&bus, &url)).await;
        let answer = read_until_closed(&mut stream, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
        assert!(start.elapsed() >= limits.request, "{:?}", start.elapsed());
        bus.stop().await;
    }

    #[tokio::test]
    async fn silent_connections_at_the_cap_do_not_block_a_valid_request() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 4,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        // A new client for each round: each request is on a new connection.
        let mut silent = Vec::new();
        for round in 0..3 {
            // Fill the cap again with silent connections.
            for _ in 0..limits.connections {
                silent.push(raw(&bus, "").await);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            let response = initialize(&reqwest::Client::new(), url.expose())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "round {round}");
        }
        // The oldest silent connection was replaced: it is closed.
        assert_eq!(
            read_until_closed(&mut silent[0], Duration::from_secs(2)).await,
            Some(String::new())
        );
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_new_connection_is_refused_only_when_each_one_is_busy() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 2,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let implementer = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let reviewer = bus
            .issue_bound(&fixture.member_ref(&fixture.reviewer))
            .unwrap();
        // Two requests in progress: the cap is full of busy connections.
        let mut busy = vec![
            raw(&bus, &half_body(&bus, &implementer)).await,
            raw(&bus, &half_body(&bus, &reviewer)).await,
        ];
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut third = raw(&bus, &send_request(&bus, &implementer)).await;
        assert_eq!(
            read_until_closed(&mut third, Duration::from_secs(2)).await,
            Some(String::new()),
            "no answer"
        );
        // The busy connections are still open.
        for stream in &mut busy {
            assert_eq!(
                read_until_closed(stream, Duration::from_millis(200)).await,
                None
            );
        }
        bus.stop().await;
    }

    #[tokio::test]
    async fn the_slow_bodies_of_one_member_do_not_block_another_member() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 6,
            member_requests: 2,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let implementer = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let reviewer = bus
            .issue_bound(&fixture.member_ref(&fixture.reviewer))
            .unwrap();
        let mut slow = Vec::new();
        for _ in 0..limits.member_requests {
            slow.push(raw(&bus, &half_body(&bus, &implementer)).await);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        // One more request of the same member gets `429`.
        let mut more = raw(&bus, &half_body(&bus, &implementer)).await;
        let answer = read_until_closed(&mut more, Duration::from_secs(2))
            .await
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 429"), "{answer}");
        // Another member gets its answers.
        let client = reqwest::Client::new();
        for _ in 0..5 {
            let response = initialize(&client, reviewer.expose()).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        bus.stop().await;
    }

    /// The count of connections that each thread of the flood test opens.
    /// The test opens about 100 connections in total, so that it puts no
    /// pressure on the ports of the machine.
    const FLOOD_CONNECTIONS: usize = 25;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn valid_requests_get_answers_while_threads_open_connections() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 4,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        // One raw keep-alive connection: each request goes on it, and the
        // first request proves it. (An HTTP client can open a new
        // connection for a request; a new connection has proved nothing.)
        let members = tool_request(&bus, &url, "members", json!({}));
        let mut client = raw(&bus, &members).await;
        let (head, _) = read_response(&mut client).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");

        // Four tasks open one-byte connections at the same time as the valid
        // requests. Each one keeps its connections open, so that the cap is
        // full and each new connection replaces an older one.
        let addr = bus.local_addr();
        let flood: Vec<_> = (0..4)
            .map(|_| {
                tokio::spawn(async move {
                    let mut kept = Vec::new();
                    for _ in 0..FLOOD_CONNECTIONS {
                        use tokio::io::AsyncWriteExt as _;
                        // One byte: a part of a head.
                        let mut stream = connect_raw(addr).await;
                        let _ = stream.write_all(b"P").await;
                        kept.push(stream);
                        tokio::task::yield_now().await;
                    }
                    kept
                })
            })
            .collect();
        for _ in 0..20 {
            use tokio::io::AsyncWriteExt as _;
            client.write_all(members.as_bytes()).await.unwrap();
            let (head, body) = read_response(&mut client).await;
            assert!(head.starts_with("http/1.1 200"), "{head}");
            assert!(body.contains("reviewer"), "{body}");
        }
        let mut kept = Vec::new();
        for task in flood {
            kept.extend(task.await.unwrap());
        }
        // The cap held: fewer than 4 connections of the flood are still
        // open, because one slot is the client's.
        let mut open = 0;
        for stream in &mut kept {
            if read_until_closed(stream, Duration::from_millis(20))
                .await
                .is_none()
            {
                open += 1;
            }
        }
        assert!(open < limits.connections, "{open} open");
        bus.stop().await;
    }

    #[tokio::test]
    async fn the_cap_logs_one_line_at_the_start_and_one_at_the_end_of_an_episode() {
        let capture = capture_trace();
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 2,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let mut kept = vec![raw(&bus, "").await, raw(&bus, "").await];
        // The count goes over the cap and back again ten times: each time
        // one connection replaces the oldest one, and one more replaces the
        // next one and closes at once.
        // The cycles take longer than the log interval (400 ms), so that an
        // episode that ends at the first dip below the cap shows a second
        // start line.
        for _ in 0..10 {
            kept.push(raw(&bus, "").await);
            drop(raw(&bus, "").await);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let text = capture.logs.text();
        assert_eq!(text.matches("at its connection cap;").count(), 1, "{text}");
        assert_eq!(
            text.matches("below its connection cap").count(),
            0,
            "{text}"
        );
        // Below the cap for the interval: the episode ends with one line.
        drop(kept);
        let mut ended = false;
        for _ in 0..100 {
            if capture.logs.text().contains("below its connection cap") {
                ended = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        bus.stop().await;
        let text = capture.logs.text();
        assert!(ended, "{text}");
        assert_eq!(text.matches("at its connection cap;").count(), 1, "{text}");
        // At most one line each interval while the episode lasts: the
        // cycles take about 600 ms (more on a loaded machine), the interval
        // is 400 ms. A line at each of the 20 replacements is far more.
        assert!(
            text.matches("still at its connection cap").count() <= 5,
            "{text}"
        );
        assert_eq!(
            text.matches("below its connection cap").count(),
            1,
            "{text}"
        );
        assert!(text.contains("refused=0"), "{text}");
    }

    /// A server whose hub answers each post after `delay`. Returns the count
    /// of posts that the hub got.
    async fn slow_server(
        fixture: &Fixture,
        limits: Limits,
        delay: Duration,
    ) -> (Arc<BusServer>, Arc<AtomicUsize>) {
        let (hub, mut rx) = hub();
        let posts = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&posts);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                if let HubCommand::Post { draft, reply, .. } = command {
                    count.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let _ = reply.send(Ok(receipt_for(1, &draft)));
                    });
                }
            }
        });
        let bus = BusServer::start_with(hub, fixture.store.clone(), 0, limits, os_peer_check())
            .await
            .unwrap();
        (bus, posts)
    }

    /// Limits for the tests of the connection timer. Each check has a margin
    /// of at least 600 ms, for a loaded machine.
    const TIMER_LIMITS: Limits = Limits {
        first_head: Duration::from_millis(300),
        idle: Duration::from_millis(2000),
        request: Duration::from_secs(10),
        ..LONG_LIMITS
    };

    /// The margin of the timer tests.
    const TIMER_MARGIN: Duration = Duration::from_millis(600);

    #[tokio::test]
    async fn a_request_late_in_the_idle_time_is_not_cut() {
        let fixture = Fixture::new().await;
        let (bus, posts) = slow_server(&fixture, TIMER_LIMITS, TIMER_MARGIN * 2).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let mut stream = raw(&bus, &tool_request(&bus, &url, "members", json!({}))).await;
        let (head, _) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        // The request starts `TIMER_MARGIN` before the end of the idle time
        // and lasts two times as long: the timer must not fire while it is
        // in progress.
        tokio::time::sleep(TIMER_LIMITS.idle - TIMER_MARGIN).await;
        {
            use tokio::io::AsyncWriteExt as _;
            stream
                .write_all(send_request(&bus, &url).as_bytes())
                .await
                .unwrap();
        }
        let (head, body) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(body.contains("delivered_to"), "{body}");
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        bus.stop().await;
    }

    #[tokio::test]
    async fn after_a_long_first_request_the_idle_time_starts_at_the_answer() {
        let fixture = Fixture::new().await;
        // The first request lasts much longer than the first-head limit.
        let (bus, posts) = slow_server(&fixture, TIMER_LIMITS, TIMER_MARGIN * 2).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let mut stream = raw(&bus, &send_request(&bus, &url)).await;
        let (head, _) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        // Not before the idle limit, counted from the answer...
        assert_eq!(
            read_until_closed(&mut stream, TIMER_LIMITS.idle - TIMER_MARGIN).await,
            None,
            "closed before the idle limit"
        );
        // ...and not never.
        assert_eq!(
            read_until_closed(&mut stream, TIMER_MARGIN + Duration::from_secs(3)).await,
            Some(String::new()),
            "still open after the idle limit"
        );
        bus.stop().await;
    }

    /// Sends `request` on the connection and checks that the answer is `200`.
    async fn request_ok(stream: &mut TcpStream, request: &str) {
        use tokio::io::AsyncWriteExt as _;
        stream.write_all(request.as_bytes()).await.unwrap();
        let (head, _) = read_response(stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
    }

    #[tokio::test]
    async fn the_cap_replaces_the_proven_connection_that_is_idle_longest() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 2,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let members = tool_request(&bus, &url, "members", json!({}));
        let mut first = connect_raw(bus.local_addr()).await;
        request_ok(&mut first, &members).await;
        let mut second = connect_raw(bus.local_addr()).await;
        request_ok(&mut second, &members).await;
        // The first connection was accepted first, but it was used last.
        request_ok(&mut first, &members).await;
        // A third connection at the cap: each one made a valid request, so
        // one of them goes, the one that is idle longest.
        let mut third = connect_raw(bus.local_addr()).await;
        request_ok(&mut third, &members).await;
        assert_eq!(
            read_until_closed(&mut second, Duration::from_secs(2)).await,
            Some(String::new())
        );
        request_ok(&mut first, &members).await;
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_new_member_connection_goes_after_each_older_connection_with_one_byte() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 4,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        // Four connections with no token that send one byte each.
        let mut attacker = Vec::new();
        for _ in 0..4 {
            attacker.push(raw(&bus, "P").await);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // A member connects and has sent nothing yet.
        let mut member = connect_raw(bus.local_addr()).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        // One more connection with one byte: it replaces the oldest
        // connection with no valid request, not the member's.
        attacker.push(raw(&bus, "P").await);
        tokio::time::sleep(Duration::from_millis(50)).await;
        request_ok(&mut member, &tool_request(&bus, &url, "members", json!({}))).await;
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_part_of_a_head_never_replaces_a_proven_connection() {
        let fixture = Fixture::new().await;
        let limits = Limits {
            connections: 4,
            ..LONG_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let members = tool_request(&bus, &url, "members", json!({}));
        let mut proven = connect_raw(bus.local_addr()).await;
        request_ok(&mut proven, &members).await;
        // Eight connections with no token, each with a part of a head.
        let mut attacker = Vec::new();
        for _ in 0..8 {
            attacker.push(raw(&bus, "POST /mcp/").await);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        request_ok(&mut proven, &members).await;
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_slow_head_does_not_extend_the_first_head_limit() {
        use tokio::io::AsyncWriteExt as _;

        let fixture = Fixture::new().await;
        let limits = Limits {
            first_head: Duration::from_millis(900),
            ..TEST_LIMITS
        };
        let bus = quiet_server(&fixture, limits).await;
        let start = tokio::time::Instant::now();
        let stream = connect_raw(bus.local_addr()).await;
        let (mut read, mut write) = stream.into_split();
        // One byte each third of the limit, for three times the limit.
        let step = limits.first_head / 3;
        let writer = tokio::spawn(async move {
            for byte in b"POST /mcp/xyz HTTP/1.1".iter().take(9) {
                if write.write_all(&[*byte]).await.is_err() {
                    break;
                }
                tokio::time::sleep(step).await;
            }
        });
        let mut rest = Vec::new();
        let closed = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::io::AsyncReadExt::read_to_end(&mut read, &mut rest),
        )
        .await;
        let waited = start.elapsed();
        assert!(closed.is_ok(), "still open");
        assert!(waited >= limits.first_head, "{waited:?}");
        // The time counts from the accept, not from the last byte (which
        // comes at 8 steps).
        assert!(waited < limits.first_head + step * 3, "{waited:?}");
        writer.abort();
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_head_over_the_read_buffer_gets_431() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, LONG_LIMITS).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let request = tool_request(&bus, &url, "members", json!({})).replacen(
            "\r\n",
            &format!("\r\nx-pad: {}\r\n", "a".repeat(READ_BUFFER_BYTES + 1024)),
            1,
        );
        let mut stream = raw(&bus, &request).await;
        let answer = read_until_closed(&mut stream, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 431"), "{answer}");
        // A head below the buffer works.
        let request = tool_request(&bus, &url, "members", json!({})).replacen(
            "\r\n",
            &format!("\r\nx-pad: {}\r\n", "a".repeat(READ_BUFFER_BYTES / 2)),
            1,
        );
        let mut stream = raw(&bus, &request).await;
        let (head, _) = read_response(&mut stream).await;
        assert!(head.starts_with("http/1.1 200"), "{head}");
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_408_ends_the_tool_of_the_request() {
        let fixture = Fixture::new().await;
        // The hub keeps each reply and never answers.
        let (hub, mut rx) = hub();
        let replies = Arc::new(StdMutex::new(Vec::new()));
        let kept = Arc::clone(&replies);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                if let HubCommand::Post { reply, .. } = command {
                    kept.lock().unwrap().push(reply);
                }
            }
        });
        // Long enough for the tool to reach the hub on a loaded machine.
        let limits = Limits {
            request: Duration::from_secs(2),
            ..LONG_LIMITS
        };
        let bus = BusServer::start_with(hub, fixture.store.clone(), 0, limits, os_peer_check())
            .await
            .unwrap();
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let mut stream = raw(&bus, &send_request(&bus, &url)).await;
        let answer = read_until_closed(&mut stream, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
        // The tool stopped: it dropped its wait for the hub. It does not
        // wait `ANSWER_LIMIT` (10 s).
        assert!(
            eventually_within(Duration::from_secs(3), || {
                let replies = replies.lock().unwrap();
                replies.len() == 1 && replies[0].is_closed()
            })
            .await
        );
        bus.stop().await;
    }

    #[tokio::test]
    async fn a_client_close_ends_the_tool_of_the_request() {
        let fixture = Fixture::new().await;
        // The hub keeps each reply and never answers.
        let (hub, mut rx) = hub();
        let replies = Arc::new(StdMutex::new(Vec::new()));
        let kept = Arc::clone(&replies);
        tokio::spawn(async move {
            while let Some(command) = rx.recv().await {
                if let HubCommand::Post { reply, .. } = command {
                    kept.lock().unwrap().push(reply);
                }
            }
        });
        let bus =
            BusServer::start_with(hub, fixture.store.clone(), 0, LONG_LIMITS, os_peer_check())
                .await
                .unwrap();
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let stream = raw(&bus, &send_request(&bus, &url)).await;
        assert!(
            eventually_within(Duration::from_secs(3), || replies.lock().unwrap().len()
                == 1)
            .await,
            "the hub got the post"
        );
        // The client closes the connection while the hub holds the post.
        drop(stream);
        assert!(
            eventually_within(Duration::from_secs(3), || replies.lock().unwrap()[0]
                .is_closed())
            .await,
            "the tool still waits for the hub"
        );
        bus.stop().await;
    }

    /// Four connections: idle, a half-sent head, a half-sent body, and a
    /// tool call that the hub does not answer.
    async fn open_connections(bus: &BusServer, url: &BusUrl) -> Vec<TcpStream> {
        let idle = raw(bus, "").await;
        let half_head = raw(bus, "POST /mcp/x HTTP/1.1\r\nhost: 127.0.0.1\r\n").await;
        let half_body = raw(bus, &half_body(bus, url)).await;
        let open_call = raw(bus, &send_request(bus, url)).await;
        // Let the server read each request.
        tokio::time::sleep(Duration::from_millis(100)).await;
        vec![idle, half_head, half_body, open_call]
    }

    /// The count of live tasks after the tasks of the test setup ended.
    async fn settled_tasks() -> usize {
        tokio::time::sleep(Duration::from_millis(200)).await;
        alive_tasks()
    }

    #[tokio::test]
    async fn stop_closes_each_connection_at_once_and_leaves_no_task() {
        for _ in 0..3 {
            let fixture = Fixture::new().await;
            let (hub, mut rx) = hub();
            let keeper = tokio::spawn(async move {
                let mut kept = Vec::new();
                while let Some(command) = rx.recv().await {
                    kept.push(command);
                }
            });
            let before = settled_tasks().await;
            let bus =
                BusServer::start_with(hub, fixture.store.clone(), 0, LONG_LIMITS, os_peer_check())
                    .await
                    .unwrap();
            let url = bus
                .issue_bound(&fixture.member_ref(&fixture.implementer))
                .unwrap();
            let mut streams = open_connections(&bus, &url).await;
            let start = tokio::time::Instant::now();
            assert!(
                tokio::time::timeout(Duration::from_secs(5), bus.stop())
                    .await
                    .is_ok(),
                "stop waits for the grace"
            );
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{:?}",
                start.elapsed()
            );
            let mut answers = Vec::new();
            for stream in &mut streams {
                answers.push(
                    read_until_closed(stream, Duration::from_secs(3))
                        .await
                        .expect("the connection is closed"),
                );
            }
            assert_eq!(answers[0], "");
            assert_eq!(answers[1], "");
            // A request in progress gets 503.
            assert!(answers[2].starts_with("HTTP/1.1 503"), "{}", answers[2]);
            assert!(answers[3].starts_with("HTTP/1.1 503"), "{}", answers[3]);
            assert!(refuses_connections(bus.local_addr()).await);
            // No task of the server stays: not the tool of the `send`,
            // which waits `ANSWER_LIMIT` for the hub.
            assert!(
                eventually_within(Duration::from_secs(3), || alive_tasks() <= before).await,
                "{} tasks, {before} before",
                alive_tasks()
            );
            drop(bus);
            keeper.abort();
        }
    }

    #[tokio::test]
    async fn a_drop_closes_each_connection_at_once_and_leaves_no_task() {
        let fixture = Fixture::new().await;
        let (hub, mut rx) = hub();
        tokio::spawn(async move {
            let mut kept = Vec::new();
            while let Some(command) = rx.recv().await {
                kept.push(command);
            }
        });
        let before = settled_tasks().await;
        let bus =
            BusServer::start_with(hub, fixture.store.clone(), 0, LONG_LIMITS, os_peer_check())
                .await
                .unwrap();
        let addr = bus.local_addr();
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let mut streams = open_connections(&bus, &url).await;
        drop(bus);
        for stream in &mut streams {
            assert!(
                read_until_closed(stream, Duration::from_secs(3))
                    .await
                    .is_some(),
                "the connection is closed"
            );
        }
        assert!(refuses_connections(addr).await);
        assert!(
            eventually_within(Duration::from_secs(3), || alive_tasks() <= before).await,
            "{} tasks, {before} before",
            alive_tasks()
        );
    }

    #[tokio::test]
    async fn a_second_stop_waits_for_the_first_one() {
        let fixture = Fixture::new().await;
        let bus = quiet_server(&fixture, LONG_LIMITS).await;
        let url = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let mut streams = open_connections(&bus, &url).await;
        let first = bus.stop();
        let second = async {
            // Starts after the first one took the lock.
            tokio::task::yield_now().await;
            bus.stop().await;
            // Each connection is closed when the second stop returns.
            let mut closed = 0;
            for stream in &mut streams {
                // The close is in the socket already: no wait.
                if read_until_closed(stream, Duration::ZERO).await.is_some() {
                    closed += 1;
                }
            }
            closed
        };
        let ((), closed) = tokio::join!(first, second);
        assert_eq!(closed, 4);
    }

    #[tokio::test]
    async fn drain_aborts_each_task_that_is_left_after_the_grace() {
        let mut tasks = JoinSet::new();
        tasks.spawn(async {});
        tasks.spawn(std::future::pending::<()>());
        let start = tokio::time::Instant::now();
        let in_time = tokio::time::timeout(
            Duration::from_secs(5),
            drain(&mut tasks, Duration::from_millis(200)),
        )
        .await
        .expect("drain ends after the grace");
        assert!(!in_time);
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert!(tasks.is_empty());
        // A set whose tasks end in time.
        tasks.spawn(async {});
        assert!(drain(&mut tasks, Duration::from_secs(5)).await);
    }

    #[test]
    fn the_tool_handler_refuses_a_request_with_another_path() {
        let member = MemberRef {
            member: MemberId::from("m"),
            room: crate::model::RoomId::from("r"),
        };
        let parts_of = |uri: &str| {
            let mut request = Request::new(Body::empty());
            *request.uri_mut() = uri.parse().unwrap();
            request.extensions_mut().insert(member.clone());
            request.into_parts().0
        };
        assert_eq!(member_of_parts(&parts_of(MCP_PATH)).unwrap(), member);
        for uri in [
            format!("/mcp/{}", "ab".repeat(32)),
            "/mcp?x=1".to_owned(),
            "/".to_owned(),
        ] {
            assert!(member_of_parts(&parts_of(&uri)).is_err(), "{uri}");
        }
        let mut no_member = parts_of(MCP_PATH);
        no_member.extensions.clear();
        assert!(member_of_parts(&no_member).is_err());
    }

    #[test]
    fn the_request_for_rmcp_holds_no_token() {
        let token = "ab".repeat(32);
        let mut outer = Request::new(Body::from("{}"));
        *outer.method_mut() = Method::POST;
        *outer.uri_mut() = format!("/mcp/{token}?x={token}").parse().unwrap();
        outer.headers_mut().insert(
            http::header::HOST,
            HeaderValue::from_static("127.0.0.1:4100"),
        );
        outer
            .extensions_mut()
            .insert(format!("an extension {token}"));
        outer
            .extensions_mut()
            .insert(ConnectionTag(Arc::new(Connection::new(None, None))));
        let member = MemberRef {
            member: MemberId::from("m"),
            room: crate::model::RoomId::from("r"),
        };
        let (parts, body) = outer.into_parts();
        let inner = mcp_request(parts, body, member.clone());
        assert_eq!(inner.uri(), MCP_PATH);
        assert_eq!(inner.method(), Method::POST);
        assert_eq!(inner.headers()["host"], "127.0.0.1:4100");
        assert_eq!(inner.extensions().get::<MemberRef>(), Some(&member));
        assert!(inner.extensions().get::<String>().is_none());
        assert!(inner.extensions().get::<ConnectionTag>().is_none());
        assert_eq!(inner.extensions().len(), 1);
        let debug = format!("{inner:?}");
        assert!(!debug.contains(&token), "{debug}");
    }

    #[tokio::test]
    async fn a_busy_port_gives_a_bind_error() {
        let fixture = Fixture::new().await;
        let (hub, _rx) = hub();
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let error = BusServer::start_with(
            hub,
            fixture.store.clone(),
            port,
            Limits::DEFAULT,
            os_peer_check(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, BusError::Bind(_)), "{error:?}");
    }

    #[tokio::test]
    async fn issue_revokes_the_old_url_and_call_needs_no_http() {
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let member = fixture.member_ref(&fixture.reviewer);
        let old = bus.issue_bound(&member).unwrap();
        let new = bus.issue_bound(&member).unwrap();
        assert_eq!(bus.resolve(&old), None);
        assert_eq!(bus.resolve(&new), Some(member.clone()));
        let result = bus
            .call(&member, "send", json!({"to": ["impl"], "body": "hi"}))
            .await
            .unwrap();
        assert_eq!(result["delivered_to"], json!(["impl"]));
        assert_eq!(
            seen.lock().unwrap()[0].0,
            PostOrigin::Member(fixture.reviewer.id.clone())
        );
        // No `Debug` output holds a token.
        let debug = format!("{bus:?}");
        assert!(!debug.contains(&token_of(&new)), "{debug}");
        assert!(!debug.contains(&token_of(&old)), "{debug}");
        bus.stop().await;
    }

    /// `logging::capture(TRACE)` with a second registered dispatcher, so
    /// that a callsite that another test thread hit first is not lost (the
    /// method of `cli_env::probe::tests::capture_trace`, PR #85).
    struct TraceCapture {
        logs: crate::logging::LogCapture,
        _second: tracing::Dispatch,
    }

    fn capture_trace() -> TraceCapture {
        let second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let logs = crate::logging::capture(tracing::Level::TRACE);
        tracing::callsite::rebuild_interest_cache();
        TraceCapture {
            logs,
            _second: second,
        }
    }

    /// Runs the client work on its own thread, so that the capture of this
    /// thread holds only the lines of the server.
    async fn on_client_thread<F, Fut>(work: F)
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = ()>,
    {
        let (done, wait) = oneshot::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(work());
            let _ = done.send(());
        });
        wait.await.unwrap();
    }

    /// A link of the hub that does nothing: the test has no supervisor.
    pub(super) struct NoSupervisor;

    impl crate::hub::SupervisorLink for NoSupervisor {
        fn member_added(&self, _member: MemberId) {}
        fn wake(&self, _member: MemberId) {}
        fn stop_member(&self, _member: MemberId, _end_session: bool) {}
    }

    /// Calls a tool, checks that it answers in less than `ANSWER_LIMIT`, and
    /// returns its result.
    pub(super) async fn timed_call(
        client: &RunningService<RoleClient, ()>,
        name: &'static str,
        args: Value,
    ) -> CallToolResult {
        let start = Instant::now();
        let result = call_tool(client, name, args).await;
        let waited = start.elapsed();
        assert!(waited < tools::ANSWER_LIMIT, "{name}: {waited:?}");
        result
    }

    /// The tool names of `tools/list` for a client.
    pub(super) async fn listed_names(client: &RunningService<RoleClient, ()>) -> Vec<String> {
        client
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .map(|tool| tool.name.to_string())
            .collect()
    }

    /// The moderator tools over HTTP, with the real hub
    /// (`docs/design-m2.md`, section 8; `docs/design-m5.md`, section 7.2):
    /// the tool lists, the results of `redirect`, `refuse` and `close_room`,
    /// `allow` with an error of the hub, `NotModerator`, `AlreadyDecided`,
    /// `send` to `all`, and no token in a log line. `gate_tests` has each
    /// rule of the gate tools.
    #[tokio::test]
    async fn the_moderator_tools_work_over_http_with_the_real_hub() {
        let capture = capture_trace();
        let fixture = Fixture::with_moderator().await;
        let lead = fixture.moderator.clone().unwrap();
        let (lead_ref, impl_ref) = (
            fixture.member_ref(&lead),
            fixture.member_ref(&fixture.implementer),
        );
        let (implementer, reviewer, room) = (
            fixture.implementer.clone(),
            fixture.reviewer.clone(),
            fixture.room.id.clone(),
        );
        let store = fixture.store.clone();
        let (hub, hub_task) = crate::hub::spawn_hub(
            fixture.writer,
            store.clone(),
            Arc::new(NoSupervisor),
            Arc::new(crate::events::RecordingSink::new()),
        );
        // Two messages of agents with no recipient: rule 6 gives each one to
        // the moderator as a gate item (`docs/design-m5.md`, section 4.1).
        let mut undecided = Vec::new();
        for (from, body) in [
            (&implementer, "who reviews this?"),
            (&reviewer, "a duplicate"),
        ] {
            let draft = MessageDraft {
                to: Vec::new(),
                body: body.into(),
                kind: Some(crate::model::MessageKind::Question),
                reply_to: None,
                urgent: false,
            };
            let receipt = hub
                .post(PostOrigin::Member(from.id.clone()), draft)
                .await
                .unwrap();
            assert!(receipt.delivered_to.is_empty());
            undecided.push(receipt.seq);
        }
        let (asked, duplicate) = (undecided[0], undecided[1]);
        let bus = BusServer::start(hub.clone(), store.clone()).await.unwrap();
        let lead_url = bus.issue_bound(&lead_ref).unwrap();
        let impl_url = bus.issue_bound(&impl_ref).unwrap();
        let tokens = [token_of(&lead_url), token_of(&impl_url)];
        let (proposal_tx, proposal_rx) = oneshot::channel();
        on_client_thread(move || async move {
            let moderator = connect(&lead_url).await;
            let agent = connect(&impl_url).await;
            assert_eq!(listed_names(&moderator).await, tools::MODERATOR_TOOL_NAMES);
            assert_eq!(listed_names(&agent).await, tools::TOOL_NAMES);

            // Another agent gets `NotModerator`, also with a valid seq.
            for (tool, args) in [
                ("allow", json!({"seq": asked})),
                (
                    "redirect",
                    json!({"seq": asked, "to": ["reviewer"], "reason": "x"}),
                ),
                ("refuse", json!({"seq": asked, "reason": "no"})),
                ("close_room", json!({"summary": "done"})),
            ] {
                let refused = timed_call(&agent, tool, args).await;
                assert_eq!(refused.is_error, Some(true), "{tool}");
                assert_eq!(text(&refused), HubError::NotModerator.to_string(), "{tool}");
            }

            // The hub refuses `allow` of a message that names nobody.
            let allowed = timed_call(&moderator, "allow", json!({"seq": asked})).await;
            assert_eq!(allowed.is_error, Some(true));
            assert_eq!(
                text(&allowed),
                HubError::NothingToAllow { seq: asked }.to_string()
            );
            let routed = timed_call(
                &moderator,
                "redirect",
                json!({"seq": asked, "to": ["reviewer"], "reason": "you own correctness"}),
            )
            .await;
            assert_eq!(routed.is_error, Some(false), "{}", text(&routed));
            // The decision notice to the sender takes the next `seq`.
            assert_eq!(
                json_of(&routed),
                json!({
                    "seq": asked,
                    "delivered_to": ["reviewer"],
                    "to_human": false,
                    "notice_seq": duplicate + 1
                })
            );
            // The first decision wins. A second call is a result, not an
            // error (`docs/design-m5.md`, section 7.2).
            let again = timed_call(
                &moderator,
                "redirect",
                json!({"seq": asked, "to": ["human"], "reason": "x"}),
            )
            .await;
            assert_eq!(again.is_error, Some(false));
            assert_eq!(json_of(&again), tools::already_decided(asked, "lead"));

            let dismissed = timed_call(
                &moderator,
                "refuse",
                json!({"seq": duplicate, "reason": "the same question as before"}),
            )
            .await;
            assert_eq!(dismissed.is_error, Some(false), "{}", text(&dismissed));
            assert_eq!(
                json_of(&dismissed),
                json!({"seq": duplicate, "notice_seq": duplicate + 2})
            );

            // The moderator can send to `all` (rule 3).
            let sent = timed_call(
                &moderator,
                "send",
                json!({"to": ["all"], "body": "the plan is ready"}),
            )
            .await;
            assert_eq!(sent.is_error, Some(false), "{}", text(&sent));
            let content = json_of(&sent);
            let mut names: Vec<&str> = content["delivered_to"]
                .as_array()
                .unwrap()
                .iter()
                .map(|name| name.as_str().unwrap())
                .collect();
            names.sort_unstable();
            assert_eq!(names, ["impl", "reviewer"]);
            // Another agent cannot.
            let refused = timed_call(&agent, "send", json!({"to": ["all"], "body": "x"})).await;
            assert_eq!(text(&refused), HubError::AllNotAllowed.to_string());

            let proposed = timed_call(
                &moderator,
                "close_room",
                json!({"summary": "The fix is merged."}),
            )
            .await;
            assert_eq!(proposed.is_error, Some(false), "{}", text(&proposed));
            let seq = json_of(&proposed)["seq"].as_i64().unwrap();
            let open = timed_call(&moderator, "close_room", json!({"summary": "again"})).await;
            assert_eq!(text(&open), HubError::CloseProposalOpen(seq).to_string());

            // #459 (`docs/design-agent-view.md`, section 6.8): the M3 tool
            // `request_compact` is gone. A call gets the text of an unknown
            // tool with the tools of the member.
            let tools = tools::MODERATOR_TOOL_NAMES.join(", ");
            let unknown =
                timed_call(&moderator, "request_compact", json!({"member": "impl"})).await;
            assert_eq!(unknown.is_error, Some(true));
            assert_eq!(
                text(&unknown),
                format!("unknown tool \"request_compact\"; the tools are: {tools}")
            );
            // The four tools of #459 refuse an agent that is not the
            // moderator, before `turns.rs` and `control.rs` run.
            for tool in ["read_turns", "stop_turn", "compact", "restart"] {
                let refused = timed_call(&agent, tool, json!({"member": "impl"})).await;
                assert_eq!(refused.is_error, Some(true), "{tool}");
                assert_eq!(text(&refused), HubError::NotModerator.to_string(), "{tool}");
            }

            // The unknown-tool text names the tools of the member.
            let unknown = timed_call(&agent, "request_compact", json!({})).await;
            assert_eq!(
                text(&unknown),
                "unknown tool \"request_compact\"; the tools are: send, members, read_log"
            );
            moderator.cancel().await.unwrap();
            agent.cancel().await.unwrap();
            proposal_tx.send(seq).unwrap();
        })
        .await;
        let proposal = proposal_rx.await.unwrap();
        let message = store
            .messages(&room, Some(proposal - 1), 1, None)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(message.seq, proposal);
        assert_eq!(message.from, lead.id);
        assert_eq!(message.body, "The fix is merged.");
        assert_eq!(message.kind, crate::model::MessageKind::Result);

        bus.stop().await;
        drop(bus);
        drop(hub);
        hub_task.await.unwrap();
        let text = capture.logs.text();
        assert!(text.contains("bus tool call"), "no tool line in:\n{text}");
        for token in &tokens {
            assert!(!text.contains(token.as_str()), "a token in:\n{text}");
            assert!(
                !text.contains(&token[..16]),
                "a part of a token in:\n{text}"
            );
        }
        assert!(!text.contains("/mcp/"), "a token path in:\n{text}");
    }

    #[tokio::test]
    async fn no_log_line_holds_a_token() {
        let capture = capture_trace();
        let fixture = Fixture::new().await;
        let (bus, seen) = server(&fixture).await;
        let live = bus
            .issue_bound(&fixture.member_ref(&fixture.implementer))
            .unwrap();
        let revoked = bus
            .issue_bound(&fixture.member_ref(&fixture.reviewer))
            .unwrap();
        bus.revoke(&fixture.reviewer.id);
        let tokens = [token_of(&live), token_of(&revoked)];
        let port = bus.port();
        {
            let (live, revoked) = (live.clone(), revoked.clone());
            on_client_thread(move || async move {
                let client = connect(&live).await;
                for (tool, args) in [
                    ("send", json!({"to": ["reviewer"], "body": "secret body"})),
                    ("send", json!({"to": ["reviewer"], "body": "closed"})),
                    ("send", json!({"to": [], "body": "x", "from": "reviewer"})),
                    ("members", json!({})),
                    ("read_log", json!({"from": "nobody"})),
                    ("route", json!({})),
                ] {
                    let _ = client
                        .call_tool(CallToolRequestParams::new(tool).with_arguments(object(args)))
                        .await;
                }
                client.cancel().await.unwrap();
                let http = reqwest::Client::new();
                for url in [revoked.expose().to_owned()] {
                    let _ = initialize(&http, &url).send().await;
                }
                let _ = initialize(&http, live.expose())
                    .header("origin", "http://evil.example")
                    .send()
                    .await;
                let _ = initialize(&http, live.expose())
                    .header("host", format!("evil.example:{port}"))
                    .send()
                    .await;
            })
            .await;
        }
        bus.stop().await;
        assert_eq!(seen.lock().unwrap().len(), 2);
        let text = capture.logs.text();
        // The capture works: it has lines of the server and of the tools.
        for line in [
            "the bus server listens on loopback",
            "bus tool call",
            "a bus request with no valid token",
            "a bus request with a foreign Host or an Origin",
            "the bus server stopped",
        ] {
            assert!(text.contains(line), "no line {line:?} in:\n{text}");
        }
        for token in &tokens {
            assert!(!text.contains(token.as_str()), "a token in:\n{text}");
            assert!(
                !text.contains(&token[..16]),
                "a part of a token in:\n{text}"
            );
        }
        assert!(!text.contains("/mcp/"), "a token path in:\n{text}");
    }
}
