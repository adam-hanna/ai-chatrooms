//! The phone side of the protocol (`docs/design-phone.md`, sections 6.3,
//! 6.4, 7 and 8): dial, try again, call, events and pairing. No Tauri: the
//! phone app (issue 3.1) gives the network, the clock and the list of
//! computers, and it shows what this module says.
//!
//! ## Parts
//!
//! - [`Network`] and [`Connection`]: the connection behind a trait. The real
//!   one is [`IrohNetwork`] on `iroh`. A test gives a stand-in computer, so
//!   that no test of the retry needs a network.
//! - [`Clock`]: the time is an argument. Each wait and each time limit of
//!   section 7.4 goes through it. [`SystemClock`] is the clock of the app;
//!   a test gives a clock that it moves itself (`testing::ManualClock`, with
//!   the feature `test-support`), so that no test waits real seconds.
//! - [`Link`]: one paired computer. It dials (the relay that it knows for
//!   5 s, then the lookup for 20 s), says `Hello`, waits 10 s for the
//!   `Welcome`, and then gives the events and runs the calls. When the
//!   connection ends, it reads the close code ([`reason_for`]) and tries
//!   again after 1 s, doubled up to 30 s, or it stops until [`Link::poke`].
//! - [`Link::call`]: a read has a limit of 60 s and ends with the connection.
//!   A change has a request ID and no limit while the connection is alive.
//!   It stays open over a break: after a new connection with the same
//!   `bootId` the phone sends it again with the same ID. After a new `bootId`,
//!   or 5 minutes after its first send ([`OPEN_CHANGE_LIFE`]), the phone never
//!   sends it again and says [`OUTCOME_UNKNOWN`] (section 6.4).
//! - [`begin_pairing`]: the phone part of a pairing (section 8.1). The phone
//!   refuses a pairing text whose secret is not exactly 32 bytes, derives the
//!   pairing key with [`pairing::pairing_key_seed`], and connects on an
//!   endpoint only for the pairing, which closes after the session. It sends
//!   the public key of its lasting device key, which is never the pairing key.
//!   It never stores the secret, the pairing key or the public pairing key.
//!
//! ## What is never in a log line above debug
//!
//! A key, a secret, a pairing text, an address or relay of the computer, a
//! command argument, an answer and an event payload. The log lines say the
//! state and the reason only.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::hex::{self, HexError};
use crate::identity::DeviceKey;
use crate::paired::{ComputerEntry, ListError, PairedList};
use crate::pairing::{
    self, KEY_BYTES, PairFromComputer, PairFromPhone, PairRefusal, PairingText, PairingTextError,
};
use crate::surface::{self, Effect};
use crate::view::{LinkState, Reason, UpdateSide};
use crate::wire::{
    self, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode, ComputerVersion, Confirmation,
    FromComputer, FromPhone, OLDEST_PROTOCOL, PAIR_FRAME_MAX, PROTOCOL, PUSH_FRAME_MAX, Push,
    REPLY_FRAME_MAX, Reply,
};

// ---------------------------------------------------------------------------
// Constants of the phone

/// The sentence of a change whose outcome is not known (section 6.4). The
/// composer keeps the text.
pub const OUTCOME_UNKNOWN: &str =
    "It is not known if this action was done. Look before you try again.";

/// The sentence for the device that loses the race for one pairing code
/// (section 8.1). It is best effort: two devices with the pairing key have
/// one key at the relay, so the device that loses can also get no answer.
pub const CODE_USED: &str = "Another device used this code. Choose 'Do not allow' at the computer.";

/// A change that was open at a break is sent again only within this time
/// from its first send (section 6.4). The ledger of the computer keeps an
/// ended entry for this time from the end of the change, which is later
/// than the first send: so the phone never sends a change again after the
/// computer forgot it. The life ends at the earlier of this time on the
/// wall clock and on the monotonic clock, so a wall clock that goes back
/// does not make it longer (issue #599).
pub const OPEN_CHANGE_LIFE: Duration = Duration::from_secs(5 * 60);

/// At most this many changes are open at the same time (the 64 entries of
/// the ledger of the computer). Issue 2.1: the computer also refuses a new
/// change with `unavailable` when its 64 entries run or ended in the last
/// 5 minutes, so a phone with fewer open changes can get that refusal; the
/// phone app shows it (issue 4.1). A change over this count waits in the
/// phone.
pub const MAX_OPEN_CHANGES: usize = 64;

/// The reads that keep their own limit in the core, not the 60 s of a read
/// (section 7.4). They still end with the connection.
pub const OWN_LIMIT_READS: &[&str] = &["list_models", "list_sessions"];

/// The longest write of a control frame. The control stream has the highest
/// priority, so a write that waits longer means a connection that does not
/// work: the phone closes it.
pub const CONTROL_WRITE_LIMIT: Duration = wire::HELLO_TO_WELCOME;

/// After a failed `Hello`, the phone waits this long for the close code of
/// the computer, so that `NotPaired` or `Version` is read and not lost.
pub const CLOSE_CODE_WAIT: Duration = Duration::from_secs(1);

/// The longest pairing session: the life of the code at the computer, and a
/// margin for the last answer. The computer ends the code first.
pub const PAIRING_LIMIT: Duration =
    Duration::from_secs(pairing::CODE_LIFE.as_secs() + wire::HELLO_TO_WELCOME.as_secs());

/// The events that wait for the phone app. When the app does not take them,
/// the link stops to read the event stream, and the credit of the computer
/// stops the sends (section 6.3).
pub const EVENT_QUEUE: usize = 64;

// ---------------------------------------------------------------------------
// The clock

/// A future that the traits of this module give back.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The time of the client. Each wait and each time limit goes through it.
pub trait Clock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64;
    /// Milliseconds on a clock that never goes back, from a fixed point of
    /// this process: the clock of [`Clock::sleep`]. The default is the
    /// monotonic clock of the OS (`std::time::Instant`); a clock of a test
    /// that moves its own time gives its own.
    fn monotonic_ms(&self) -> i64 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let start = *START.get_or_init(std::time::Instant::now);
        i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }
    /// Milliseconds on a clock that never goes back, that nobody can set,
    /// and that also counts the time while the device sleeps, from a fixed
    /// point (the start of the device). The app lock of the phone measures
    /// the time away on it (docs/design-phone.md, section 16.1). The default
    /// is [`Clock::monotonic_ms`], which may not count a sleep: the phone
    /// app gives a clock of the OS that does.
    fn boot_ms(&self) -> i64 {
        self.monotonic_ms()
    }
    /// A future that ends after `wait`.
    fn sleep(&self, wait: Duration) -> BoxFuture<'static, ()>;
}

/// The clock of the app: the time of the OS and the timer of tokio.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
            })
    }

    fn sleep(&self, wait: Duration) -> BoxFuture<'static, ()> {
        Box::pin(tokio::time::sleep(wait))
    }
}

fn millis(wait: Duration) -> i64 {
    i64::try_from(wait.as_millis()).unwrap_or(i64::MAX)
}

fn until(now: i64, at: i64) -> Duration {
    Duration::from_millis(u64::try_from(at.saturating_sub(now)).unwrap_or(0))
}

/// `work`, for at most `limit` on `clock`. `None` at the limit.
async fn within<T>(clock: &dyn Clock, limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    let sleep = clock.sleep(limit);
    tokio::select! {
        biased;
        out = work => Some(out),
        () = sleep => None,
    }
}

async fn maybe(sleep: Option<BoxFuture<'static, ()>>) {
    match sleep {
        Some(sleep) => sleep.await,
        None => std::future::pending().await,
    }
}

/// The wait before the try after `failures` failed tries: [`wire::RETRY_FIRST`],
/// doubled, at most [`wire::RETRY_MAX`] (section 7.4).
pub fn retry_wait(failures: u32) -> Duration {
    let factor = 1u32.checked_shl(failures.min(31)).unwrap_or(u32::MAX);
    wire::RETRY_FIRST
        .checked_mul(factor)
        .map_or(wire::RETRY_MAX, |wait| wait.min(wire::RETRY_MAX))
}

// ---------------------------------------------------------------------------
// The connection behind a trait

/// The half of a stream that the phone writes.
pub type SendStream = Box<dyn AsyncWrite + Send + Unpin>;

/// The half of a stream that the phone reads.
pub type RecvStream = Box<dyn AsyncRead + Send + Unpin>;

/// How a connection ended, or why a dial failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The computer closed it with an application code and reason bytes
    /// (section 7.3).
    Closed { code: u64, reason: Vec<u8> },
    /// No answer, a reset, the end with no traffic, or a dial that found
    /// nobody.
    Lost,
    /// This phone closed it.
    Local,
}

/// One connection to the computer, on one ALPN.
pub trait Connection: Send + Sync {
    /// The key of the computer that the handshake proved.
    fn computer(&self) -> [u8; KEY_BYTES];
    /// `true` when the path goes through a relay.
    fn relayed(&self) -> bool;
    /// The relay of the computer, as the connection sees it.
    fn relay(&self) -> Option<String>;
    /// A new bidirectional stream: the control stream, a call, a pairing.
    fn open_bi(&self) -> BoxFuture<'_, Result<(SendStream, RecvStream), Ending>>;
    /// The stream of the events, which the computer opens after the
    /// `Welcome` (section 7.1).
    fn accept_uni(&self) -> BoxFuture<'_, Result<RecvStream, Ending>>;
    /// Ends when the connection ended, with how.
    fn closed(&self) -> BoxFuture<'_, Ending>;
    /// Closes the connection with an application code.
    fn close(&self, code: u32, reason: &[u8]);
}

/// How a dial finds the computer (section 7.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The relay that the phone knows, as a hint.
    Relay(String),
    /// The key only: the lookup service gives the relay.
    Lookup,
}

/// The endpoint did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointError(pub String);

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the endpoint did not start: {}", self.0)
    }
}

impl std::error::Error for EndpointError {}

/// The network of the phone: the endpoint with the lasting device key, and
/// a new endpoint for each pairing.
pub trait Network: Send + Sync {
    /// The public key of the lasting device key: the ID of this phone.
    fn device_key(&self) -> [u8; KEY_BYTES];
    /// What the OS says: `false` when the phone has no network.
    fn online(&self) -> bool;
    /// Dials the computer on [`wire::REMOTE_ALPN`] with the device key.
    fn dial(
        &self,
        computer: [u8; KEY_BYTES],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>>;
    /// A new endpoint only for one pairing, with the pairing key and no
    /// publisher (sections 8.1 and 10).
    fn pairing_endpoint(
        &self,
        pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>>;
    /// The OS says that the network changed.
    fn network_changed(&self) -> BoxFuture<'_, ()>;
}

/// The endpoint of one pairing.
pub trait PairingEndpoint: Send + Sync {
    /// Dials the computer on [`wire::PAIR_ALPN`] with the pairing key.
    fn connect(
        &self,
        computer: [u8; KEY_BYTES],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>>;
    /// Closes the endpoint and waits until it is closed.
    fn shut(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// The relay that the phone knows for [`wire::DIAL_WITH_RELAY`], then the
/// lookup for [`wire::DIAL_WITH_LOOKUP`]. A close code of the computer on
/// the first dial is final: the computer answered.
async fn dial_two_steps<'a, F>(
    clock: &dyn Clock,
    relay: Option<&str>,
    mut dial: F,
) -> Result<Arc<dyn Connection>, Ending>
where
    F: FnMut(Route) -> BoxFuture<'a, Result<Arc<dyn Connection>, Ending>>,
{
    if let Some(relay) = relay {
        match within(
            clock,
            wire::DIAL_WITH_RELAY,
            dial(Route::Relay(relay.to_owned())),
        )
        .await
        {
            Some(Ok(conn)) => return Ok(conn),
            Some(Err(ending @ Ending::Closed { .. })) => return Err(ending),
            Some(Err(_)) | None => {}
        }
    }
    within(clock, wire::DIAL_WITH_LOOKUP, dial(Route::Lookup))
        .await
        .unwrap_or(Err(Ending::Lost))
}

// ---------------------------------------------------------------------------
// Close codes and reasons (section 7.3)

/// What the phone does after a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Tries again after the wait of [`retry_wait`].
    TryAgain,
    /// Tries again only when the user asks, or when the app comes to the
    /// front ([`Link::poke`]).
    Stop,
}

fn unanswered(online: bool) -> Reason {
    if online {
        Reason::Unreachable
    } else {
        Reason::Offline
    }
}

/// The side that must update after a `Version` close: from the
/// [`ComputerVersion`] in the reason, by the protocol, then by the app
/// version. A reason that does not read names the phone: the phone app does
/// not update itself, and the computer that sent such a reason is newer.
fn version_side(reason: &[u8], app_version: &str) -> UpdateSide {
    let Ok(computer) = serde_json::from_slice::<ComputerVersion>(reason) else {
        return UpdateSide::Phone;
    };
    computer
        .side_for(PROTOCOL)
        .or_else(|| {
            wire::app_version_side(app_version, &computer.app_version)
                .ok()
                .flatten()
        })
        .unwrap_or(UpdateSide::Phone)
}

/// The reason and the next step for how a connection ended. `online` is the
/// word of the OS; `app_version` is the version of this phone app.
///
/// A close code that this build does not know, and code 0, is a normal
/// close: the general text of a closed connection
/// (`Reason::Stopping { update: false }`, "The app on the computer closed."),
/// and the phone tries again by its usual rule (section 7.3).
pub fn reason_for(ending: &Ending, online: bool, app_version: &str) -> (Reason, Next) {
    let Ending::Closed { code, reason } = ending else {
        return (unanswered(online), Next::TryAgain);
    };
    let Some(close) = CloseCode::from_code(*code) else {
        return (Reason::Stopping { update: false }, Next::TryAgain);
    };
    let said = match close {
        CloseCode::NotPaired => Reason::NotPaired,
        CloseCode::Version => Reason::Version {
            side: version_side(reason, app_version),
        },
        CloseCode::RemoteOff => Reason::RemoteOff,
        CloseCode::Replaced => Reason::Replaced,
        CloseCode::Stopping => Reason::Stopping {
            update: reason.as_slice() == wire::STOPPING_FOR_UPDATE,
        },
        CloseCode::BadFrame => Reason::BadFrame,
    };
    let next = if close.tries_again() {
        Next::TryAgain
    } else {
        Next::Stop
    };
    (said, next)
}

// ---------------------------------------------------------------------------
// Calls

/// Why a call gave no answer. The phone app gives the UI [`CallError::kind`]
/// and [`CallError::message`] as a `CommandError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallError {
    /// The computer answered with this error, unchanged: the `CommandError`
    /// of the command, or a refusal of the bridge.
    Failed { kind: String, message: String },
    /// No connection: a new action fails at once (section 6.4).
    NotConnected,
    /// The connection ended before the answer of a read. Try again.
    Lost,
    /// A read had no answer in 60 s (section 7.4). Try again.
    TimedOut,
    /// A change whose outcome is not known: the computer restarted (a new
    /// `bootId`), 5 minutes passed from its first send with no answer, or the
    /// link stopped.
    /// The phone never sends it again ([`OUTCOME_UNKNOWN`]).
    OutcomeUnknown,
    /// Only the computer can run this command.
    DesktopOnly,
    /// The command needs the proof of the user, and the request has no
    /// confirmation for this request ID, command and arguments.
    NeedsProof,
    /// The arguments are larger than the limit of a call.
    TooLarge,
    /// The answer was not a frame of this protocol.
    BadAnswer,
    /// The same request ID is already open.
    DuplicateRequest,
    /// The random source of the OS failed.
    NoRandom,
}

impl CallError {
    /// The kind of the `CommandError` for the UI.
    pub fn kind(&self) -> &str {
        match self {
            Self::Failed { kind, .. } => kind,
            Self::NotConnected | Self::Lost | Self::TimedOut | Self::OutcomeUnknown => {
                "unavailable"
            }
            Self::DesktopOnly | Self::NeedsProof | Self::TooLarge | Self::DuplicateRequest => {
                "invalid"
            }
            Self::BadAnswer | Self::NoRandom => "internal",
        }
    }

    /// The sentence for the UI.
    pub fn message(&self) -> String {
        match self {
            Self::Failed { message, .. } => message.clone(),
            Self::NotConnected => "The phone is not connected to the computer.".to_owned(),
            Self::Lost => {
                "The connection to the computer ended before the answer. Try again.".to_owned()
            }
            Self::TimedOut => "The computer did not answer in 60 seconds. Try again.".to_owned(),
            Self::OutcomeUnknown => OUTCOME_UNKNOWN.to_owned(),
            Self::DesktopOnly => wire::DESKTOP_ONLY.to_owned(),
            Self::NeedsProof => "This action needs your confirmation first.".to_owned(),
            Self::TooLarge => "The request is too large for the phone.".to_owned(),
            Self::BadAnswer => "The answer of the computer could not be read.".to_owned(),
            Self::DuplicateRequest => "This action is already on the way.".to_owned(),
            Self::NoRandom => "The phone could not make a request ID.".to_owned(),
        }
    }
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for CallError {}

/// One call before it leaves the phone. Only [`CallRequest::new`] makes one,
/// so a command that a phone cannot call never leaves the phone.
///
/// It is not `Clone` (issue #599): [`Link::call`] takes it, so its request
/// ID goes out with one call only, and a copy cannot give that ID a new
/// life after the computer forgot it (then the change could run twice). A
/// new try is a new request with a new ID.
///
/// ```compile_fail
/// use aichatrooms_remote::client::CallRequest;
/// fn copy(request: CallRequest) -> (CallRequest, CallRequest) {
///     (request.clone(), request)
/// }
/// ```
#[derive(PartialEq)]
pub struct CallRequest {
    command: String,
    args: Value,
    request_id: Option<String>,
    confirmation: Option<Confirmation>,
}

impl fmt::Debug for CallRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallRequest")
            .field("command", &self.command)
            .field("request_id", &self.request_id)
            .field("confirmed", &self.confirmation.is_some())
            .finish_non_exhaustive()
    }
}

impl CallRequest {
    /// A call of `command` with `args`. A change, and a call that needs the
    /// proof of the user, get a new random request ID (section 6.4).
    ///
    /// # Errors
    ///
    /// [`CallError::DesktopOnly`] for a command that a phone cannot call
    /// (`surface::phone_may_call`), [`CallError::NoRandom`] when the random
    /// source fails.
    pub fn new(command: &str, args: Value) -> Result<Self, CallError> {
        let rule = surface::command(command)
            .filter(|rule| rule.phone())
            .ok_or(CallError::DesktopOnly)?;
        let needs_id = rule.effect == Effect::Change || surface::needs_proof(command, &args);
        let request_id = if needs_id {
            Some(wire::new_request_id().map_err(|_| CallError::NoRandom)?)
        } else {
            None
        };
        Ok(Self {
            command: command.to_owned(),
            args,
            request_id,
            confirmation: None,
        })
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn args(&self) -> &Value {
        &self.args
    }

    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// `true` when the command is a change.
    pub fn is_change(&self) -> bool {
        surface::command(&self.command).is_some_and(|rule| rule.effect == Effect::Change)
    }

    /// `true` when the phone must ask for the proof of the user first
    /// (section 16.1).
    pub fn needs_proof(&self) -> bool {
        surface::needs_proof(&self.command, &self.args)
    }

    /// The request with the confirmation of this request ID, command and
    /// arguments. The phone app (issue 3.1) calls it only after the proof of
    /// the user in the prompt of the OS.
    #[must_use]
    pub fn confirmed_by_user(mut self) -> Self {
        if let Some(id) = &self.request_id {
            self.confirmation = Some(Confirmation::for_call(id, &self.command, &self.args));
        }
        self
    }

    /// `true` when the call has the confirmation that it needs.
    fn proof_is_there(&self) -> bool {
        if !self.needs_proof() {
            return true;
        }
        match (&self.request_id, &self.confirmation) {
            (Some(id), Some(confirmation)) => confirmation.matches(id, &self.command, &self.args),
            _ => false,
        }
    }
}

enum CallFault {
    /// The stream or the connection ended. The computer can have the call.
    Lost,
    /// The answer was not a frame of this protocol.
    BadFrame,
}

/// One call on its own stream: one frame out, one frame back. `written`
/// hears when the frame is out (or when the call ends before that).
async fn call_on(
    session: &Session,
    call: &Call,
    written: Option<oneshot::Sender<()>>,
) -> Result<Reply, CallFault> {
    let (mut send, mut recv) = session.conn.open_bi().await.map_err(|_| CallFault::Lost)?;
    wire::write_frame(&mut send, call, CALL_FRAME_MAX)
        .await
        .map_err(|_| CallFault::Lost)?;
    let _ = send.shutdown().await;
    if let Some(written) = written {
        let _ = written.send(());
    }
    match wire::read_frame::<Reply, _>(&mut recv, REPLY_FRAME_MAX).await {
        Ok(reply) => Ok(reply),
        Err(error) if error.close_code().is_some() => Err(CallFault::BadFrame),
        Err(_) => Err(CallFault::Lost),
    }
}

fn reply_result(reply: Reply) -> Result<Value, CallError> {
    match reply {
        Reply::Done { value } => Ok(value),
        Reply::Failed { kind, message } => Err(CallError::Failed { kind, message }),
    }
}

// ---------------------------------------------------------------------------
// The link to one computer

/// What the link gives the phone app, in the order of the computer.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkEvent {
    /// A new connection gave its `Welcome`. The phone app gives its UI one
    /// `core://resync` (section 6.3). `restarted`: the `bootId` changed, so
    /// the app on the computer restarted.
    Welcome {
        computer_name: String,
        app_version: String,
        restarted: bool,
    },
    /// An event or a notice of the computer. The app sends
    /// [`Link::ack`] after it gave it to its UI.
    Push(Push),
    /// The computer removed this phone after an `Unpair`.
    Unpaired,
}

/// The computer that a link dials.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkConfig {
    pub computer: [u8; KEY_BYTES],
    /// The relay that the phone knows, as a hint.
    pub relay: Option<String>,
    /// The version of the phone app (section 7.5).
    pub app_version: String,
}

impl fmt::Debug for LinkConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkConfig")
            .field("computer", &pairing::short_key(&self.computer))
            .field("app_version", &self.app_version)
            .finish_non_exhaustive()
    }
}

impl LinkConfig {
    /// The link to a computer of the list.
    ///
    /// # Errors
    ///
    /// A [`HexError`] for an entry whose key is not 32 bytes of hex.
    pub fn for_entry(entry: &ComputerEntry, app_version: &str) -> Result<Self, HexError> {
        Ok(Self {
            computer: entry.key_bytes()?,
            relay: entry.relay.clone(),
            app_version: app_version.to_owned(),
        })
    }
}

struct Session {
    id: u64,
    conn: Arc<dyn Connection>,
    control: tokio::sync::Mutex<SendStream>,
    boot_id: String,
    bad_frame: AtomicBool,
    unpaired: watch::Sender<bool>,
}

impl Session {
    /// The computer sent a frame that is not of this protocol: the phone
    /// closes with `BadFrame` and stops (section 7.3).
    fn fault(&self) {
        if !self.bad_frame.swap(true, Ordering::SeqCst) {
            tracing::warn!("remote link: the computer sent a frame that is not of this protocol");
        }
        self.conn.close(CloseCode::BadFrame.code(), b"");
    }

    async fn send_control(&self, clock: &dyn Clock, frame: &FromPhone) -> Result<(), ()> {
        let write = async {
            let mut send = self.control.lock().await;
            wire::write_frame(&mut *send, frame, CONTROL_FRAME_MAX).await
        };
        match within(clock, CONTROL_WRITE_LIMIT, write).await {
            Some(Ok(())) => Ok(()),
            _ => {
                self.conn.close(0, b"");
                Err(())
            }
        }
    }
}

struct OpenChange {
    call: Call,
    done: oneshot::Sender<Result<Value, CallError>>,
    /// The session whose task runs it now, if one does.
    on_session: Option<u64>,
    /// The time of its first send, on the wall clock and on the monotonic
    /// clock. It is never sent again from [`OPEN_CHANGE_LIFE`] after it on
    /// either clock, also when connections come and go.
    first_sent: i64,
    first_sent_mono: i64,
    _slot: OwnedSemaphorePermit,
}

/// A time on both clocks of [`Clock`].
#[derive(Clone, Copy)]
struct Now {
    wall: i64,
    mono: i64,
}

impl Now {
    fn of(clock: &dyn Clock) -> Self {
        Self {
            wall: clock.now_ms(),
            mono: clock.monotonic_ms(),
        }
    }
}

impl OpenChange {
    /// The milliseconds of life that are left at `now`: the fewer of the two
    /// clocks. Zero or less: the life ended.
    fn life_left(&self, now: Now) -> i64 {
        let life = millis(OPEN_CHANGE_LIFE);
        let wall = self
            .first_sent
            .saturating_add(life)
            .saturating_sub(now.wall);
        let mono = self
            .first_sent_mono
            .saturating_add(life)
            .saturating_sub(now.mono);
        wall.min(mono)
    }
}

#[derive(Default)]
struct Inner {
    relay: Option<String>,
    session: Option<Arc<Session>>,
    open: HashMap<String, OpenChange>,
    boot_id: Option<String>,
    interest: Option<FromPhone>,
}

#[derive(Default)]
struct Tasks {
    set: JoinSet<()>,
    stopped: bool,
}

struct Shared {
    net: Arc<dyn Network>,
    clock: Arc<dyn Clock>,
    computer: [u8; KEY_BYTES],
    app_version: String,
    state: watch::Sender<LinkState>,
    events: mpsc::Sender<LinkEvent>,
    inner: Mutex<Inner>,
    tasks: Mutex<Tasks>,
    poke: tokio::sync::Notify,
    /// The count of pokes. The wait after a failed try takes a poke that
    /// came after the start of that try (a poke during a dial tries again at
    /// once). The wait after a session takes only a poke after its end, and
    /// a stop only a poke after the stop: a poke while connected is not kept
    /// for later (else a stop after a close code would dial again at once).
    pokes: AtomicU64,
    calls: Semaphore,
    open_slots: Arc<Semaphore>,
    next_session: AtomicU64,
}

impl Shared {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tasks(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `task` in the set of the link. After a stop, nothing starts.
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks();
        while tasks.set.try_join_next().is_some() {}
        if !tasks.stopped {
            tasks.set.spawn(task);
        }
    }

    fn reason_for(&self, ending: &Ending) -> (Reason, Next) {
        reason_for(ending, self.net.online(), &self.app_version)
    }

    fn set_state(&self, state: LinkState) {
        tracing::info!(state = ?StateKind(&state), "remote link");
        self.state.send_replace(state);
    }

    /// The least life that an open change has left at `now`, in ms.
    fn open_deadline(inner: &Inner, now: Now) -> Option<i64> {
        inner
            .open
            .values()
            .map(|change| change.life_left(now))
            .min()
    }

    /// Takes each open change at the end of its life at `now`.
    fn take_expired(inner: &mut Inner, now: Now) -> Vec<OpenChange> {
        let expired: Vec<String> = inner
            .open
            .iter()
            .filter(|(_, change)| change.life_left(now) <= 0)
            .map(|(id, _)| id.clone())
            .collect();
        expired
            .iter()
            .filter_map(|id| inner.open.remove(id))
            .collect()
    }

    /// Ends each open change with [`CallError::OutcomeUnknown`].
    fn fail_open(open: Vec<OpenChange>) {
        if !open.is_empty() {
            tracing::info!(
                count = open.len(),
                "remote link: open changes ended with no known outcome"
            );
        }
        for change in open {
            let _ = change.done.send(Err(CallError::OutcomeUnknown));
        }
    }

    fn resolve(&self, id: &str, result: Result<Value, CallError>) {
        let change = self.inner().open.remove(id);
        if let Some(change) = change {
            let _ = change.done.send(result);
        }
    }

    /// The task of `session` for the change ended with no answer: it stays
    /// open for the next connection.
    fn release(&self, id: &str, session: u64) {
        if let Some(change) = self.inner().open.get_mut(id)
            && change.on_session == Some(session)
        {
            change.on_session = None;
        }
    }

    /// Waits until `wake_at`, or a poke after the count `seen`. Ends the open
    /// changes at the end of their life on the way.
    async fn wait(&self, wake_at: Option<i64>, seen: u64) {
        loop {
            // A permit of the `Notify` from the connected time wakes the
            // select below once; the count then sends it back to wait.
            if self.pokes.load(Ordering::SeqCst) > seen {
                return;
            }
            let both = Now::of(&*self.clock);
            let now = both.wall;
            let left = Self::open_deadline(&self.inner(), both);
            if left.is_some_and(|left| left <= 0) {
                let open = Self::take_expired(&mut self.inner(), both);
                Self::fail_open(open);
                continue;
            }
            if wake_at.is_some_and(|wake| wake <= now) {
                return;
            }
            let wake = wake_at.map(|at| self.clock.sleep(until(now, at)));
            let expire = left.map(|left| self.clock.sleep(until(0, left)));
            tokio::select! {
                () = self.poke.notified() => {}
                () = maybe(wake) => return,
                () = maybe(expire) => {}
            }
        }
    }
}

/// The kind of a state, for a log line with no reason text in it.
struct StateKind<'a>(&'a LinkState);

impl fmt::Debug for StateKind<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            LinkState::Connecting => f.write_str("connecting"),
            LinkState::Connected { relayed } => write!(f, "connected (relayed: {relayed})"),
            LinkState::Retrying { reason, .. } => write!(f, "retrying ({reason:?})"),
            LinkState::Stopped { reason } => write!(f, "stopped ({reason:?})"),
        }
    }
}

enum Greet {
    Ended,
    BadFrame,
}

async fn greet(
    conn: &dyn Connection,
    hello: &FromPhone,
) -> Result<(SendStream, RecvStream, FromComputer), Greet> {
    let (mut send, mut recv) = conn.open_bi().await.map_err(|_| Greet::Ended)?;
    wire::write_frame(&mut send, hello, CONTROL_FRAME_MAX)
        .await
        .map_err(|_| Greet::Ended)?;
    match wire::read_frame::<FromComputer, _>(&mut recv, CONTROL_FRAME_MAX).await {
        Ok(frame) => Ok((send, recv, frame)),
        Err(error) if error.close_code().is_some() => Err(Greet::BadFrame),
        Err(_) => Err(Greet::Ended),
    }
}

/// One dial, the `Hello` and the `Welcome`.
async fn connect(shared: &Arc<Shared>) -> Result<Arc<Session>, (Reason, Next)> {
    let relay = shared.inner().relay.clone();
    let clock = &*shared.clock;
    let net = &*shared.net;
    let computer = shared.computer;
    let conn = dial_two_steps(clock, relay.as_deref(), |route| net.dial(computer, route))
        .await
        .map_err(|ending| shared.reason_for(&ending))?;
    let bad_frame = |conn: &dyn Connection| {
        tracing::warn!("remote link: the computer sent a frame that is not of this protocol");
        conn.close(CloseCode::BadFrame.code(), b"");
        (Reason::BadFrame, Next::Stop)
    };
    if conn.computer() != shared.computer {
        return Err(bad_frame(&*conn));
    }
    let hello = FromPhone::Hello {
        protocol: PROTOCOL,
        app_version: shared.app_version.clone(),
    };
    let (send, recv, welcome) =
        match within(clock, wire::HELLO_TO_WELCOME, greet(&*conn, &hello)).await {
            Some(Ok(greeted)) => greeted,
            Some(Err(Greet::BadFrame)) => return Err(bad_frame(&*conn)),
            Some(Err(Greet::Ended)) => {
                let ending = within(clock, CLOSE_CODE_WAIT, conn.closed())
                    .await
                    .unwrap_or(Ending::Lost);
                conn.close(0, b"");
                return Err(shared.reason_for(&ending));
            }
            None => {
                conn.close(0, b"");
                return Err((unanswered(shared.net.online()), Next::TryAgain));
            }
        };
    let FromComputer::Welcome {
        protocol,
        app_version,
        computer_name,
        boot_id,
    } = welcome
    else {
        return Err(bad_frame(&*conn));
    };
    if !(OLDEST_PROTOCOL..=PROTOCOL).contains(&protocol) {
        return Err(bad_frame(&*conn));
    }
    match wire::app_version_side(&shared.app_version, &app_version) {
        Ok(None) => {}
        Ok(Some(side)) => {
            conn.close(CloseCode::Version.code(), b"");
            return Err((Reason::Version { side }, Next::Stop));
        }
        Err(_) => return Err(bad_frame(&*conn)),
    }
    let (unpaired, _) = watch::channel(false);
    let session = Arc::new(Session {
        id: shared.next_session.fetch_add(1, Ordering::SeqCst),
        conn,
        control: tokio::sync::Mutex::new(send),
        boot_id,
        bad_frame: AtomicBool::new(false),
        unpaired,
    });
    begin(shared, &session, recv, computer_name, app_version).await;
    Ok(session)
}

/// The start of a session after its `Welcome`: the rule of the `bootId`, the
/// event to the app, the readers, the interest, and each open change again.
async fn begin(
    shared: &Arc<Shared>,
    session: &Arc<Session>,
    control: RecvStream,
    computer_name: String,
    app_version: String,
) {
    let now = Now::of(&*shared.clock);
    let (restarted, stale, interest) = {
        let mut inner = shared.inner();
        let restarted = inner
            .boot_id
            .as_ref()
            .is_some_and(|boot| *boot != session.boot_id);
        let stale: Vec<OpenChange> = if restarted {
            inner.open.drain().map(|(_, change)| change).collect()
        } else {
            Shared::take_expired(&mut inner, now)
        };
        inner.boot_id = Some(session.boot_id.clone());
        inner.session = Some(session.clone());
        if let Some(relay) = session.conn.relay() {
            inner.relay = Some(relay);
        }
        (restarted, stale, inner.interest.clone())
    };
    if restarted {
        tracing::info!("remote link: the app on the computer restarted");
    }
    Shared::fail_open(stale);
    // Each open change goes again first, and the app hears the `Welcome` only
    // after its frame is out (or after a short limit). The app gives its UI a
    // `core://resync` for the `Welcome`, and the reads of the UI then come
    // after the changes on the computer (review of the phone design, P2-1).
    let again: Vec<String> = {
        let mut inner = shared.inner();
        inner
            .open
            .iter_mut()
            .filter(|(_, change)| change.on_session != Some(session.id))
            .map(|(id, change)| {
                change.on_session = Some(session.id);
                id.clone()
            })
            .collect()
    };
    let mut written = Vec::with_capacity(again.len());
    for id in again {
        tracing::debug!("remote link: an open change goes again with its request ID");
        let (out, heard) = oneshot::channel();
        written.push(heard);
        shared.spawn(run_change(shared.clone(), session.clone(), id, Some(out)));
    }
    if !written.is_empty() {
        let all_out = async {
            for heard in written {
                let _ = heard.await;
            }
        };
        let _ = within(&*shared.clock, CONTROL_WRITE_LIMIT, all_out).await;
    }
    shared.set_state(LinkState::Connected {
        relayed: session.conn.relayed(),
    });
    let _ = shared
        .events
        .send(LinkEvent::Welcome {
            computer_name,
            app_version,
            restarted,
        })
        .await;
    shared.spawn(read_control(shared.clone(), session.clone(), control));
    shared.spawn(read_events(shared.clone(), session.clone()));
    if let Some(interest) = interest {
        let _ = session.send_control(&*shared.clock, &interest).await;
    }
}

async fn read_control(shared: Arc<Shared>, session: Arc<Session>, mut recv: RecvStream) {
    loop {
        match wire::read_frame::<FromComputer, _>(&mut recv, CONTROL_FRAME_MAX).await {
            Ok(FromComputer::Unpaired) => {
                session.unpaired.send_replace(true);
                let _ = shared.events.send(LinkEvent::Unpaired).await;
            }
            Ok(FromComputer::Welcome { .. }) => return session.fault(),
            Err(error) if error.close_code().is_some() => return session.fault(),
            Err(_) => return,
        }
    }
}

async fn read_events(shared: Arc<Shared>, session: Arc<Session>) {
    let Ok(mut recv) = session.conn.accept_uni().await else {
        return;
    };
    loop {
        match wire::read_frame::<Push, _>(&mut recv, PUSH_FRAME_MAX).await {
            Ok(push) => {
                if shared.events.send(LinkEvent::Push(push)).await.is_err() {
                    return;
                }
            }
            Err(error) if error.close_code().is_some() => return session.fault(),
            Err(_) => return,
        }
    }
}

async fn run_change(
    shared: Arc<Shared>,
    session: Arc<Session>,
    id: String,
    written: Option<oneshot::Sender<()>>,
) {
    let Some(call) = shared
        .inner()
        .open
        .get(&id)
        .map(|change| change.call.clone())
    else {
        return;
    };
    let outcome = {
        let Ok(_permit) = shared.calls.acquire().await else {
            return;
        };
        call_on(&session, &call, written).await
    };
    match outcome {
        Ok(reply) => shared.resolve(&id, reply_result(reply)),
        // The stream ended with no reply. When the connection ends too, this
        // is a break: the change stays open for the next connection. When
        // the connection lives on, no second send on it can help, so the
        // outcome is not known (section 6.4).
        Err(CallFault::Lost) => {
            let ended = within(&*shared.clock, CLOSE_CODE_WAIT, session.conn.closed()).await;
            if ended.is_some() {
                shared.release(&id, session.id);
            } else {
                tracing::info!("remote link: a call stream ended with no reply");
                shared.resolve(&id, Err(CallError::OutcomeUnknown));
            }
        }
        Err(CallFault::BadFrame) => {
            session.fault();
            shared.resolve(&id, Err(CallError::OutcomeUnknown));
        }
    }
}

async fn run_read(shared: &Shared, session: &Session, call: &Call) -> Result<Value, CallError> {
    let Ok(_permit) = shared.calls.acquire().await else {
        return Err(CallError::Lost);
    };
    let work = call_on(session, call, None);
    let outcome = if OWN_LIMIT_READS.contains(&call.command.as_str()) {
        Some(work.await)
    } else {
        within(&*shared.clock, wire::READ_WITH_NO_ANSWER, work).await
    };
    match outcome {
        None => Err(CallError::TimedOut),
        Some(Ok(reply)) => reply_result(reply),
        Some(Err(CallFault::Lost)) => Err(CallError::Lost),
        Some(Err(CallFault::BadFrame)) => {
            session.fault();
            Err(CallError::BadAnswer)
        }
    }
}

async fn run(shared: Arc<Shared>) {
    let mut failures: u32 = 0;
    loop {
        // A poke after this point ends the wait after a failed try: a poke
        // or a change of the network during a dial tries again at once.
        let mut seen = shared.pokes.load(Ordering::SeqCst);
        shared.set_state(LinkState::Connecting);
        let (reason, next) = match connect(&shared).await {
            Ok(session) => {
                failures = 0;
                let ending = session.conn.closed().await;
                // A poke while connected is not kept for later.
                seen = shared.pokes.load(Ordering::SeqCst);
                let ended = if session.bad_frame.load(Ordering::SeqCst) {
                    (Reason::BadFrame, Next::Stop)
                } else {
                    shared.reason_for(&ending)
                };
                let mut inner = shared.inner();
                if inner
                    .session
                    .as_ref()
                    .is_some_and(|current| current.id == session.id)
                {
                    inner.session = None;
                }
                for change in inner.open.values_mut() {
                    if change.on_session == Some(session.id) {
                        change.on_session = None;
                    }
                }
                ended
            }
            Err(ended) => ended,
        };
        let wake_at = match next {
            Next::TryAgain => {
                let wait = retry_wait(failures);
                failures = failures.saturating_add(1);
                let at = shared.clock.now_ms().saturating_add(millis(wait));
                shared.set_state(LinkState::Retrying {
                    reason,
                    next_try_at: at,
                });
                Some(at)
            }
            Next::Stop => {
                // No earlier poke undoes a stop: only a poke from now on.
                seen = shared.pokes.load(Ordering::SeqCst);
                shared.set_state(LinkState::Stopped { reason });
                None
            }
        };
        shared.wait(wake_at, seen).await;
    }
}

/// The link of the phone to one paired computer. It keeps the connection,
/// tries again, runs the calls and gives the events. [`Link::stop`] ends each
/// task and the connection.
pub struct Link {
    shared: Arc<Shared>,
    main: Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("computer", &pairing::short_key(&self.shared.computer))
            .finish_non_exhaustive()
    }
}

impl Link {
    /// Starts the link on the runtime of the caller. The receiver gets the
    /// events in the order of the computer: take them, or the link stops to
    /// read the event stream.
    pub fn start(
        config: LinkConfig,
        net: Arc<dyn Network>,
        clock: Arc<dyn Clock>,
    ) -> (Self, mpsc::Receiver<LinkEvent>) {
        let (events, receiver) = mpsc::channel(EVENT_QUEUE);
        let (state, _) = watch::channel(LinkState::Connecting);
        let calls = usize::try_from(wire::MAX_CALLS).unwrap_or(32);
        let shared = Arc::new(Shared {
            net,
            clock,
            computer: config.computer,
            app_version: config.app_version,
            state,
            events,
            inner: Mutex::new(Inner {
                relay: config.relay,
                ..Inner::default()
            }),
            tasks: Mutex::new(Tasks::default()),
            poke: tokio::sync::Notify::new(),
            pokes: AtomicU64::new(0),
            calls: Semaphore::new(calls),
            open_slots: Arc::new(Semaphore::new(MAX_OPEN_CHANGES)),
            next_session: AtomicU64::new(1),
        });
        let main = tokio::spawn(run(shared.clone()));
        let link = Self {
            shared,
            main: Mutex::new(Some(main)),
        };
        (link, receiver)
    }

    /// The state for the UI. It changes at each step.
    pub fn state(&self) -> watch::Receiver<LinkState> {
        self.shared.state.subscribe()
    }

    /// The relay of the computer that the link knows now. The phone app
    /// writes it to the list with [`PairedList::seen`].
    pub fn relay(&self) -> Option<String> {
        self.shared.inner().relay.clone()
    }

    /// Try now: the user asked, or the app came to the front. A wait ends at
    /// once, and a stopped link tries again (section 7.3).
    pub fn poke(&self) {
        self.shared.pokes.fetch_add(1, Ordering::SeqCst);
        self.shared.poke.notify_one();
    }

    /// The OS says that the network changed: tell the endpoint, and try now.
    pub async fn network_changed(&self) {
        self.shared.net.network_changed().await;
        self.poke();
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.shared.inner().session.clone()
    }

    /// One call (section 6). A read waits at most 60 s and ends with the
    /// connection. A change waits with no limit while the connection is
    /// alive, and stays open over a break (section 6.4).
    ///
    /// # Errors
    ///
    /// A [`CallError`]. With no connection, a new call fails at once with
    /// [`CallError::NotConnected`].
    pub async fn call(&self, request: CallRequest) -> Result<Value, CallError> {
        if !request.proof_is_there() {
            return Err(CallError::NeedsProof);
        }
        let is_change = request.is_change();
        let CallRequest {
            command,
            args,
            request_id,
            confirmation,
        } = request;
        let call = Call {
            command,
            args,
            request_id,
            confirmation,
        };
        // The arguments alone have a limit of 4 MiB (`wire::CALL_ARGS_MAX`),
        // not only the frame: a larger call never leaves the phone (review of
        // the phone design, P3-2).
        let args_len = serde_json::to_vec(&call.args).map_or(usize::MAX, |bytes| bytes.len());
        if args_len > wire::CALL_ARGS_MAX {
            return Err(CallError::TooLarge);
        }
        wire::encode(&call, CALL_FRAME_MAX).map_err(|_| CallError::TooLarge)?;
        if is_change {
            self.change(call).await
        } else {
            self.read(call).await
        }
    }

    async fn read(&self, call: Call) -> Result<Value, CallError> {
        let session = self.session().ok_or(CallError::NotConnected)?;
        let (done, answer) = oneshot::channel();
        let shared = self.shared.clone();
        self.shared.spawn(async move {
            let _ = done.send(run_read(&shared, &session, &call).await);
        });
        answer.await.unwrap_or(Err(CallError::Lost))
    }

    async fn change(&self, call: Call) -> Result<Value, CallError> {
        let id = call.request_id.clone().ok_or(CallError::NoRandom)?;
        if self.session().is_none() {
            return Err(CallError::NotConnected);
        }
        let slot = self
            .shared
            .open_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| CallError::NotConnected)?;
        let (done, answer) = oneshot::channel();
        let first = Now::of(&*self.shared.clock);
        let session = {
            let mut inner = self.shared.inner();
            let session = inner.session.clone().ok_or(CallError::NotConnected)?;
            if inner.open.contains_key(&id) {
                return Err(CallError::DuplicateRequest);
            }
            inner.open.insert(
                id.clone(),
                OpenChange {
                    call,
                    done,
                    on_session: Some(session.id),
                    first_sent: first.wall,
                    first_sent_mono: first.mono,
                    _slot: slot,
                },
            );
            session
        };
        self.shared
            .spawn(run_change(self.shared.clone(), session, id, None));
        answer.await.unwrap_or(Err(CallError::OutcomeUnknown))
    }

    /// The room that the phone shows, and if the app is in front and not
    /// locked (section 6.3). The link says it again after each `Welcome`.
    pub async fn interest(&self, room: Option<String>, front: bool) {
        let frame = FromPhone::Interest { room, front };
        self.shared.inner().interest = Some(frame.clone());
        if let Some(session) = self.session() {
            let _ = session.send_control(&*self.shared.clock, &frame).await;
        }
    }

    /// The phone gave the event `seq` to its UI (section 6.3). With no
    /// connection, nothing: the next connection has its own events.
    pub async fn ack(&self, seq: u64) {
        if let Some(session) = self.session() {
            let _ = session
                .send_control(&*self.shared.clock, &FromPhone::Ack { seq })
                .await;
        }
    }

    /// Tells the computer to remove this phone (section 8.4). `true` when
    /// the computer said `Unpaired` or closed with `NotPaired`. The phone
    /// app removes the entry from its list in each case, and says so when
    /// this gives `false`.
    pub async fn unpair(&self) -> bool {
        let Some(session) = self.session() else {
            return false;
        };
        let clock = &*self.shared.clock;
        if session
            .send_control(clock, &FromPhone::Unpair)
            .await
            .is_err()
        {
            return false;
        }
        let mut unpaired = session.unpaired.subscribe();
        let told = async {
            tokio::select! {
                said = unpaired.wait_for(|said| *said) => said.is_ok(),
                ending = session.conn.closed() => matches!(
                    ending,
                    Ending::Closed { code, .. } if code == u64::from(CloseCode::NotPaired.code())
                ),
            }
        };
        within(clock, wire::HELLO_TO_WELCOME, told)
            .await
            .unwrap_or(false)
    }

    /// Removes another phone, by its short key (section 8.4).
    ///
    /// # Errors
    ///
    /// [`CallError::NeedsProof`] when the confirmation is not
    /// [`Confirmation::for_remove_phone`] of this phone,
    /// [`CallError::NotConnected`] with no connection.
    pub async fn remove_phone(
        &self,
        phone: &str,
        confirmation: Confirmation,
    ) -> Result<(), CallError> {
        if !confirmation.confirms_remove_phone(phone) {
            return Err(CallError::NeedsProof);
        }
        self.control(FromPhone::RemovePhone {
            phone: phone.to_owned(),
            confirmation,
        })
        .await
    }

    /// Turns remote access off on the computer (section 8.4).
    ///
    /// # Errors
    ///
    /// [`CallError::NeedsProof`] when the confirmation is not
    /// [`Confirmation::for_turn_off`], [`CallError::NotConnected`] with no
    /// connection.
    pub async fn turn_off(&self, confirmation: Confirmation) -> Result<(), CallError> {
        if !confirmation.confirms_turn_off() {
            return Err(CallError::NeedsProof);
        }
        self.control(FromPhone::TurnOff { confirmation }).await
    }

    async fn control(&self, frame: FromPhone) -> Result<(), CallError> {
        let session = self.session().ok_or(CallError::NotConnected)?;
        session
            .send_control(&*self.shared.clock, &frame)
            .await
            .map_err(|()| CallError::Lost)
    }

    /// The tasks of the link that still run, the main task too. Zero after
    /// [`Link::stop`].
    pub fn live_tasks(&self) -> usize {
        let main = self
            .main
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|main| !main.is_finished());
        let mut tasks = self.shared.tasks();
        while tasks.set.try_join_next().is_some() {}
        tasks.set.len() + usize::from(main)
    }

    /// Ends each task of the link and closes the connection. Each open change
    /// ends with [`CallError::OutcomeUnknown`]. After the stop no task of the
    /// link runs and it holds no connection.
    pub async fn stop(&self) {
        let mut set = {
            let mut tasks = self.shared.tasks();
            tasks.stopped = true;
            std::mem::take(&mut tasks.set)
        };
        let main = self
            .main
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(main) = main {
            main.abort();
            let _ = main.await;
        }
        set.abort_all();
        while set.join_next().await.is_some() {}
        let (session, open) = {
            let mut inner = self.shared.inner();
            let open: Vec<_> = inner.open.drain().map(|(_, change)| change).collect();
            (inner.session.take(), open)
        };
        if let Some(session) = session {
            session.conn.close(0, b"");
        }
        Shared::fail_open(open);
        tracing::info!("remote link: stopped");
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let set = {
            let mut tasks = self.shared.tasks();
            tasks.stopped = true;
            std::mem::take(&mut tasks.set)
        };
        if let Some(main) = self
            .main
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            main.abort();
        }
        drop(set);
        if let Some(session) = self.shared.inner().session.take() {
            session.conn.close(0, b"");
        }
    }
}

// ---------------------------------------------------------------------------
// Pairing (section 8.1)

/// Why a pairing did not end with a computer in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairError {
    /// The pairing text was refused before any dial: also a secret that is
    /// not exactly 32 bytes.
    Text(PairingTextError),
    /// The list of computers cannot be read. Nothing was dialled, so the
    /// code is not used.
    List(ListError),
    /// The computer said "Allow", and the list could not be written. The
    /// entry at the computer ends unconfirmed after 10 minutes; pair again.
    NotSaved(ListError),
    /// The reason for the UI.
    Reason(Reason),
}

impl fmt::Display for PairError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(error) => error.fmt(f),
            Self::List(error) | Self::NotSaved(error) => error.fmt(f),
            Self::Reason(reason) => write!(f, "the pairing ended: {reason:?}"),
        }
    }
}

impl std::error::Error for PairError {}

fn refusal_reason(refusal: PairRefusal) -> Reason {
    match refusal {
        PairRefusal::WrongCode => Reason::WrongCode,
        PairRefusal::CodeUsed => Reason::CodeUsed,
        PairRefusal::NoCode => Reason::NoCode,
        PairRefusal::Version { side } => Reason::Version { side },
        PairRefusal::TooManyPhones => Reason::TooManyPhones,
        PairRefusal::BadDeviceKey => Reason::BadDeviceKey,
    }
}

/// The public key of the pairing key of a pairing text: the key that the
/// phone connects with for [`wire::PAIR_ALPN`] (sections 8.1 and 8.5).
///
/// # Errors
///
/// [`pairing::PairingKeyError`] when the HKDF refuses (it never does).
pub fn pairing_secret_key(text: &PairingText) -> Result<iroh::SecretKey, pairing::PairingKeyError> {
    let seed = pairing::pairing_key_seed(&text.secret)?;
    Ok(iroh::SecretKey::from_bytes(seed.bytes()))
}

/// A pairing after the secret was right: both screens show the six digits,
/// and the computer asks the user. Call [`Challenged::finish`] or
/// [`Challenged::cancel`]; both close the pairing endpoint and wait for it.
/// A drop closes the connection and drops the endpoint with no wait.
pub struct Challenged {
    endpoint: Option<Box<dyn PairingEndpoint>>,
    conn: Arc<dyn Connection>,
    _send: SendStream,
    recv: RecvStream,
    digits: String,
    computer: [u8; KEY_BYTES],
    relay: Option<String>,
    computer_name: Option<String>,
    ends_at: i64,
}

impl fmt::Debug for Challenged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Challenged")
            .field("computer", &pairing::short_key(&self.computer))
            .finish_non_exhaustive()
    }
}

impl Drop for Challenged {
    fn drop(&mut self) {
        self.conn.close(0, b"");
    }
}

/// Reads the pairing text, then pairs (section 8.1, step 3).
///
/// # Errors
///
/// [`PairError::Text`] for a text that does not read, also for a secret that
/// is not exactly 32 bytes: then nothing is derived and nothing is dialled.
pub async fn begin_pairing(
    net: &dyn Network,
    clock: &dyn Clock,
    list: &PairedList,
    qr_text: &str,
    phone_name: &str,
    app_version: &str,
) -> Result<Challenged, PairError> {
    let text = PairingText::parse(qr_text).map_err(PairError::Text)?;
    pair(net, clock, list, &text, phone_name, app_version).await
}

/// Pairs with the computer of `text` until the six digits (section 8.1,
/// step 3). The phone reads its list first: a list that cannot be read
/// could not take the computer, and a dial would use the code. It derives
/// the pairing key, opens an endpoint only for the pairing, sends the secret,
/// its name and the public key of its device key, and reads the challenge.
///
/// # Errors
///
/// A [`PairError`]. On each error the pairing endpoint is closed.
pub async fn pair(
    net: &dyn Network,
    clock: &dyn Clock,
    list: &PairedList,
    text: &PairingText,
    phone_name: &str,
    app_version: &str,
) -> Result<Challenged, PairError> {
    list.read().map_err(PairError::List)?;
    let ends_at = clock.now_ms().saturating_add(millis(PAIRING_LIMIT));
    let pairing_key =
        pairing_secret_key(text).map_err(|_| PairError::Reason(Reason::EndpointFailed))?;
    let device = net.device_key();
    let pairing_public = *pairing_key.public().as_bytes();
    if !pairing::device_key_is_allowed(&device, &pairing_public, &text.computer) {
        return Err(PairError::Reason(Reason::BadDeviceKey));
    }
    let endpoint = net
        .pairing_endpoint(&pairing_key)
        .await
        .map_err(|_| PairError::Reason(Reason::EndpointFailed))?;
    drop(pairing_key);
    let hello = PairFromPhone::Hello {
        secret: hex::encode(&text.secret),
        phone_name: pairing::clean_name(phone_name).unwrap_or_else(|| "Phone".to_owned()),
        device_key: hex::encode(&device),
        protocol: PROTOCOL,
        app_version: app_version.to_owned(),
    };
    let started = within(
        clock,
        PAIRING_LIMIT,
        challenge(&*endpoint, clock, text, &hello, net.online(), app_version),
    )
    .await
    .unwrap_or(Err(Reason::NoCode));
    match started {
        Ok((conn, send, recv, nonce)) => {
            let relay = conn.relay().or_else(|| text.relay.clone());
            Ok(Challenged {
                endpoint: Some(endpoint),
                conn,
                _send: send,
                recv,
                digits: pairing::six_digits(&text.computer, &device, &nonce),
                computer: text.computer,
                relay,
                computer_name: text.computer_name.clone(),
                ends_at,
            })
        }
        Err(reason) => {
            endpoint.shut().await;
            Err(PairError::Reason(reason))
        }
    }
}

type Challenge = (
    Arc<dyn Connection>,
    SendStream,
    RecvStream,
    [u8; pairing::NONCE_BYTES],
);

async fn challenge(
    endpoint: &dyn PairingEndpoint,
    clock: &dyn Clock,
    text: &PairingText,
    hello: &PairFromPhone,
    online: bool,
    app_version: &str,
) -> Result<Challenge, Reason> {
    let conn = dial_two_steps(clock, text.relay.as_deref(), |route| {
        endpoint.connect(text.computer, route)
    })
    .await;
    let conn = conn.map_err(|ending| reason_for(&ending, online, app_version).0)?;
    let lost = |conn: &Arc<dyn Connection>| {
        conn.close(0, b"");
        unanswered(online)
    };
    if conn.computer() != text.computer {
        conn.close(CloseCode::BadFrame.code(), b"");
        return Err(Reason::BadFrame);
    }
    let Ok((mut send, mut recv)) = conn.open_bi().await else {
        return Err(lost(&conn));
    };
    if wire::write_frame(&mut send, hello, PAIR_FRAME_MAX)
        .await
        .is_err()
    {
        return Err(lost(&conn));
    }
    // The computer answers the `Hello` at once (section 8.1, step 4).
    let Some(first) = within(
        clock,
        wire::HELLO_TO_WELCOME,
        wire::read_frame::<PairFromComputer, _>(&mut recv, PAIR_FRAME_MAX),
    )
    .await
    else {
        return Err(lost(&conn));
    };
    match first {
        Ok(PairFromComputer::Challenge { nonce }) => match pairing::read_nonce(&nonce) {
            Ok(nonce) => Ok((conn, send, recv, nonce)),
            Err(_) => {
                conn.close(CloseCode::BadFrame.code(), b"");
                Err(Reason::BadFrame)
            }
        },
        Ok(PairFromComputer::Refused { reason }) => {
            conn.close(0, b"");
            Err(refusal_reason(reason))
        }
        Ok(PairFromComputer::Declined) => {
            conn.close(0, b"");
            Err(Reason::Declined)
        }
        Ok(PairFromComputer::Paired { .. }) => {
            conn.close(CloseCode::BadFrame.code(), b"");
            Err(Reason::BadFrame)
        }
        Err(error) if error.close_code().is_some() => {
            conn.close(CloseCode::BadFrame.code(), b"");
            Err(Reason::BadFrame)
        }
        // The connection ended with no answer (for example the device that
        // lost the race at the relay, section 8.1).
        Err(_) => Err(lost(&conn)),
    }
}

impl Challenged {
    /// The six digits that both screens show.
    pub fn digits(&self) -> &str {
        &self.digits
    }

    /// The name of the computer from the pairing text.
    pub fn computer_name(&self) -> Option<&str> {
        self.computer_name.as_deref()
    }

    async fn shut(&mut self) {
        self.conn.close(0, b"");
        if let Some(endpoint) = self.endpoint.take() {
            endpoint.shut().await;
        }
    }

    /// Waits for the answer of the user at the computer (section 8.1, steps
    /// 5 and 6). "Allow" writes the computer to the list. The pairing
    /// endpoint is closed before this returns. The phone stores no secret
    /// and no pairing key: its first connection on `aichatrooms/remote/1`,
    /// with the device key, confirms the entry at the computer (section 8.3).
    ///
    /// # Errors
    ///
    /// A [`PairError`]. When the last answer is lost, nothing is in the list
    /// and the user pairs again (section 8.3).
    pub async fn finish(
        mut self,
        list: &PairedList,
        clock: &dyn Clock,
    ) -> Result<ComputerEntry, PairError> {
        let now = clock.now_ms();
        let answer = within(
            clock,
            until(now, self.ends_at),
            wire::read_frame::<PairFromComputer, _>(&mut self.recv, PAIR_FRAME_MAX),
        )
        .await;
        let result = match answer {
            Some(Ok(PairFromComputer::Paired { computer_name })) => Ok(computer_name),
            Some(Ok(PairFromComputer::Declined)) => Err(Reason::Declined),
            Some(Ok(PairFromComputer::Refused { reason })) => Err(refusal_reason(reason)),
            Some(Ok(PairFromComputer::Challenge { .. })) => Err(Reason::BadFrame),
            Some(Err(error)) if error.close_code().is_some() => Err(Reason::BadFrame),
            // The connection ended with no answer: the computer does not
            // answer, or the answer was lost (section 8.3). A pairing
            // connection has no close code of section 7.3.
            Some(Err(_)) => Err(Reason::Unreachable),
            None => Err(Reason::NoCode),
        };
        if result == Err(Reason::BadFrame) {
            self.conn.close(CloseCode::BadFrame.code(), b"");
        }
        self.shut().await;
        let computer_name = result.map_err(PairError::Reason)?;
        let entry = ComputerEntry {
            key: hex::encode(&self.computer),
            relay: self.relay.clone(),
            computer_name: pairing::clean_name(&computer_name)
                .or_else(|| self.computer_name.clone()),
            name: None,
            paired_at: clock.now_ms(),
            last_seen: None,
        };
        list.add(entry.clone()).map_err(PairError::NotSaved)?;
        tracing::info!("remote pairing: the computer is in the list");
        Ok(entry)
    }

    /// Ends the pairing from the phone ("Back"). The computer takes its
    /// panel down or ignores a late answer (section 8.2).
    pub async fn cancel(mut self) {
        self.shut().await;
    }
}

// ---------------------------------------------------------------------------
// The network on iroh

/// How the endpoints of the phone are made. The default is the phone app:
/// the relays of the `iroh` project and the lookup service, to read only.
/// Start from [`EndpointPlan::default`] and change a field. A test on
/// 127.0.0.1 uses `EndpointPlan::loopback` (feature `test-support`).
#[derive(Clone, Debug)]
pub struct EndpointPlan {
    pub relay_mode: iroh::RelayMode,
    /// Find a computer by its key with the lookup service (read only: the
    /// phone publishes nothing, section 10).
    pub lookup: bool,
    /// Bind to this address only, for example `127.0.0.1:0` in a test.
    pub bind_addr: Option<SocketAddr>,
    /// The direct addresses of the computer, only for a test on 127.0.0.1.
    /// A dial by the lookup uses each of them, as an endpoint uses the routes
    /// that it learned (section 8.5).
    direct: Vec<SocketAddr>,
}

impl Default for EndpointPlan {
    fn default() -> Self {
        Self {
            relay_mode: iroh::endpoint::default_relay_mode(),
            lookup: true,
            bind_addr: None,
            direct: Vec::new(),
        }
    }
}

impl EndpointPlan {
    /// A plan for a test on 127.0.0.1: no relay, no lookup service, a bind
    /// on 127.0.0.1, and the computer at `computer` (also on 127.0.0.1).
    #[cfg(any(test, feature = "test-support"))]
    pub fn loopback(computer: SocketAddr) -> Self {
        Self::loopback_routes(&[computer])
    }

    /// [`EndpointPlan::loopback`] with more than one direct route to the
    /// computer, for the test of the Retry token (section 8.5, issue #638).
    #[cfg(any(test, feature = "test-support"))]
    pub fn loopback_routes(computer: &[SocketAddr]) -> Self {
        Self {
            relay_mode: iroh::RelayMode::Disabled,
            lookup: false,
            bind_addr: Some(SocketAddr::from(([127, 0, 0, 1], 0))),
            direct: computer.to_vec(),
        }
    }
}

fn endpoint_builder(
    key: iroh::SecretKey,
    plan: &EndpointPlan,
) -> Result<iroh::endpoint::Builder, EndpointError> {
    use iroh::address_lookup::{DnsAddressLookup, PkarrResolver};
    use iroh::endpoint::{QuicTransportConfig, presets};

    let idle = wire::IDLE_END
        .try_into()
        .map_err(|_| EndpointError("the idle time is not valid".to_owned()))?;
    // The computer opens one stream to the phone, the events (section 7.1),
    // and no bidirectional stream. `iroh` opens no stream of its own.
    let transport = QuicTransportConfig::builder()
        .keep_alive_interval(wire::KEEP_ALIVE)
        .max_idle_timeout(Some(idle))
        .max_concurrent_bidi_streams(iroh::endpoint::VarInt::from_u32(0))
        .max_concurrent_uni_streams(iroh::endpoint::VarInt::from_u32(1))
        .build();
    // `Minimal` sets only the TLS provider: no relay, no lookup and no
    // publisher. The phone adds the relays and the resolvers, never a
    // publisher, and accepts no connection (no ALPN).
    let mut builder = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .alpns(Vec::new())
        .relay_mode(plan.relay_mode.clone())
        .transport_config(transport);
    if plan.lookup {
        builder = builder
            .address_lookup(PkarrResolver::n0_dns())
            .address_lookup(DnsAddressLookup::n0_dns());
    }
    if let Some(addr) = plan.bind_addr {
        builder = builder
            .clear_ip_transports()
            .bind_addr(addr)
            .map_err(|error| EndpointError(error.to_string()))?;
    }
    Ok(builder)
}

fn ending_of(error: &iroh::endpoint::ConnectionError) -> Ending {
    use iroh::endpoint::ConnectionError;
    match error {
        ConnectionError::ApplicationClosed(close) => Ending::Closed {
            code: close.error_code.into_inner(),
            reason: close.reason.to_vec(),
        },
        ConnectionError::LocallyClosed => Ending::Local,
        _ => Ending::Lost,
    }
}

/// How a dial on `iroh` ended. `iroh` 1.7 `Endpoint::connect` gives a close
/// during the handshake as `ConnectError::Connecting` with a
/// `ConnectingError::ConnectionError`; it never gives
/// `ConnectError::Connection`. So the close code of the computer during a
/// connect, for example `NotPaired` right after its key check, is read here
/// (issue #638). An application close comes only in a protected packet,
/// after the phone checked the key of the computer; a device on the path
/// can send only a transport close, which is [`Ending::Lost`].
fn ending_of_connect(error: &iroh::endpoint::ConnectError) -> Ending {
    use iroh::endpoint::{ConnectError, ConnectingError};
    match error {
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError { source, .. },
            ..
        } => ending_of(source),
        _ => Ending::Lost,
    }
}

/// How many times a dial goes again at once after the computer refused its
/// Retry token, before a new endpoint dials (section 8.5, issue #638). Each
/// refused connect can leave a handshake on the computer that holds a slot
/// for up to 10 s (section 8.5 gives the costs), so the count is low.
pub const TOKEN_REDIALS: u32 = 1;

/// The most time for the bind of the new endpoint of issue #638.
const RENEW_LIMIT: Duration = Duration::from_secs(10);

/// Why one connect on `iroh` failed.
#[derive(Debug, PartialEq, Eq)]
enum ConnectFailure {
    /// The computer refused the Retry token, because the packet with the
    /// token came on another route than the packet that got the `Retry`
    /// (section 8.5).
    TokenRefused,
    Ended(Ending),
}

/// `true` when the computer closed the connect with the transport error
/// `INVALID_TOKEN`. It reads the type of the close, not its text.
fn token_refused(error: &iroh::endpoint::ConnectError) -> bool {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError, TransportErrorCode};
    matches!(
        error,
        ConnectError::Connecting {
            source: ConnectingError::ConnectionError {
                source: ConnectionError::ConnectionClosed(close),
                ..
            },
            ..
        } if close.error_code == TransportErrorCode::INVALID_TOKEN
    )
}

async fn iroh_connect(
    endpoint: &iroh::Endpoint,
    computer: [u8; KEY_BYTES],
    route: &Route,
    alpn: &[u8],
    direct: &[SocketAddr],
) -> Result<Arc<dyn Connection>, ConnectFailure> {
    let lost = |_| ConnectFailure::Ended(Ending::Lost);
    let id = iroh::PublicKey::from_bytes(&computer).map_err(lost)?;
    let addr = match route {
        Route::Relay(url) => {
            let url: iroh::RelayUrl = url
                .parse()
                .map_err(|_| ConnectFailure::Ended(Ending::Lost))?;
            iroh::EndpointAddr::new(id).with_relay_url(url)
        }
        Route::Lookup => direct
            .iter()
            .fold(iroh::EndpointAddr::new(id), |addr, direct| {
                addr.with_ip_addr(*direct)
            }),
    };
    match endpoint.connect(addr, alpn).await {
        Ok(conn) => Ok(Arc::new(IrohConnection(conn))),
        Err(error) if token_refused(&error) => Err(ConnectFailure::TokenRefused),
        Err(error) => Err(ConnectFailure::Ended(ending_of_connect(&error))),
    }
}

/// The two steps that the rule of the Retry token needs, so that a test can
/// script them.
trait Redial: Send + Sync {
    /// One connect to `computer` on the endpoint of now.
    fn once<'a>(
        &'a self,
        computer: [u8; KEY_BYTES],
        route: &'a Route,
    ) -> BoxFuture<'a, Result<Arc<dyn Connection>, ConnectFailure>>;
    /// A new endpoint with the same key in place of the old one, which
    /// closes.
    fn renew(&self) -> BoxFuture<'_, Result<(), EndpointError>>;
}

/// One dial with the rule of section 8.5 (issue #638). After a connect
/// whose Retry token the computer refused, the dial goes again at once, at
/// most [`TOKEN_REDIALS`] times (one), with no wait. Then a new endpoint with
/// the same key, which knows no learned route, dials once more on the same
/// route: by the relay, the only route that the computer publishes. Each
/// other failure ends the dial at once. So a dial has at most
/// `TOKEN_REDIALS + 2` connects (three) and one new endpoint.
async fn dial_with_redials(
    redial: &dyn Redial,
    computer: [u8; KEY_BYTES],
    route: &Route,
) -> Result<Arc<dyn Connection>, Ending> {
    for _ in 0..=TOKEN_REDIALS {
        match redial.once(computer, route).await {
            Ok(conn) => return Ok(conn),
            Err(ConnectFailure::TokenRefused) => {
                tracing::debug!("remote link: the computer refused the Retry token; dialing again");
            }
            Err(ConnectFailure::Ended(ending)) => return Err(ending),
        }
    }
    tracing::info!("remote link: a new endpoint dials, after two refused Retry tokens");
    if let Err(error) = redial.renew().await {
        tracing::warn!(%error, "remote link: the new endpoint did not start");
        return Err(Ending::Lost);
    }
    match redial.once(computer, route).await {
        Ok(conn) => Ok(conn),
        Err(ConnectFailure::TokenRefused) => Err(Ending::Lost),
        Err(ConnectFailure::Ended(ending)) => Err(ending),
    }
}

/// A connection of `iroh`.
struct IrohConnection(iroh::endpoint::Connection);

impl Connection for IrohConnection {
    fn computer(&self) -> [u8; KEY_BYTES] {
        *self.0.remote_id().as_bytes()
    }

    fn relayed(&self) -> bool {
        let paths = self.0.paths();
        paths
            .iter()
            .find(|path| path.is_selected())
            .is_none_or(|path| path.is_relay())
    }

    fn relay(&self) -> Option<String> {
        let paths = self.0.paths();
        paths.iter().find_map(|path| match path.remote_addr() {
            iroh::TransportAddr::Relay(url) => Some(url.to_string()),
            _ => None,
        })
    }

    fn open_bi(&self) -> BoxFuture<'_, Result<(SendStream, RecvStream), Ending>> {
        Box::pin(async move {
            let (send, recv) = self.0.open_bi().await.map_err(|error| ending_of(&error))?;
            Ok((Box::new(send) as SendStream, Box::new(recv) as RecvStream))
        })
    }

    fn accept_uni(&self) -> BoxFuture<'_, Result<RecvStream, Ending>> {
        Box::pin(async move {
            let recv = self
                .0
                .accept_uni()
                .await
                .map_err(|error| ending_of(&error))?;
            Ok(Box::new(recv) as RecvStream)
        })
    }

    fn closed(&self) -> BoxFuture<'_, Ending> {
        Box::pin(async move { ending_of(&self.0.closed().await) })
    }

    fn close(&self, code: u32, reason: &[u8]) {
        self.0.close(iroh::endpoint::VarInt::from_u32(code), reason);
    }
}

/// The network of the phone on `iroh`: one endpoint with the lasting device
/// key, with no publisher (section 10), and a new endpoint for each pairing.
pub struct IrohNetwork {
    /// The endpoint of now. The rule of the Retry token (section 8.5)
    /// replaces it with a new one with the same key.
    endpoint: Arc<Mutex<EndpointNow>>,
    plan: EndpointPlan,
    online: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The endpoint of an [`IrohNetwork`], and if [`IrohNetwork::close`] ran.
/// After the close, a new endpoint of the rule of the Retry token closes at
/// once and does not take the place of the old one.
struct EndpointNow {
    endpoint: iroh::Endpoint,
    closed: bool,
}

impl fmt::Debug for IrohNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IrohNetwork").finish_non_exhaustive()
    }
}

impl IrohNetwork {
    /// Binds the endpoint of the phone with its device key. `online` gives
    /// the word of the OS on the network.
    ///
    /// # Errors
    ///
    /// An [`EndpointError`] when the endpoint does not bind.
    pub async fn bind(
        device_key: &DeviceKey,
        plan: EndpointPlan,
        online: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, EndpointError> {
        let key = iroh::SecretKey::from_bytes(device_key.secret_bytes());
        let endpoint = endpoint_builder(key, &plan)?
            .bind()
            .await
            .map_err(|error| EndpointError(error.to_string()))?;
        Ok(Self {
            endpoint: Arc::new(Mutex::new(EndpointNow {
                endpoint,
                closed: false,
            })),
            plan,
            online,
        })
    }

    fn endpoint(&self) -> iroh::Endpoint {
        self.endpoint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .endpoint
            .clone()
    }

    /// Closes the endpoint of the phone. A new endpoint of the rule of the
    /// Retry token that starts after this closes at once.
    pub async fn close(&self) {
        let endpoint = {
            let mut now = self.endpoint.lock().unwrap_or_else(PoisonError::into_inner);
            now.closed = true;
            now.endpoint.clone()
        };
        endpoint.close().await;
    }

    /// The rule of the Retry token makes a new endpoint, for a test.
    ///
    /// # Errors
    ///
    /// An [`EndpointError`] when the new endpoint does not start, or when
    /// the network closed.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn renew_for_test(&self) -> Result<(), EndpointError> {
        self.renew().await
    }

    /// The local socket of the endpoint of now, for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.endpoint().bound_sockets()
    }
}

impl Redial for IrohNetwork {
    fn once<'a>(
        &'a self,
        computer: [u8; KEY_BYTES],
        route: &'a Route,
    ) -> BoxFuture<'a, Result<Arc<dyn Connection>, ConnectFailure>> {
        let endpoint = self.endpoint();
        Box::pin(async move {
            iroh_connect(
                &endpoint,
                computer,
                route,
                wire::REMOTE_ALPN,
                &self.plan.direct,
            )
            .await
        })
    }

    fn renew(&self) -> BoxFuture<'_, Result<(), EndpointError>> {
        let slot = Arc::clone(&self.endpoint);
        let plan = self.plan.clone();
        let key = self.endpoint().secret_key().clone();
        // A task, so that a dial that ends at its time limit never stops the
        // change half way: the new endpoint takes the place of the old one,
        // and the old one closes (`iroh` gives the close at most about 3 s).
        // The dial goes on after the close of the old endpoint (review of
        // PR #642), so that no packet of the old endpoint mixes with the
        // connect of the new one.
        let (done, swapped) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let new = match tokio::time::timeout(RENEW_LIMIT, async {
                endpoint_builder(key, &plan)?
                    .bind()
                    .await
                    .map_err(|error| EndpointError(error.to_string()))
            })
            .await
            {
                Ok(Ok(new)) => new,
                Ok(Err(error)) => {
                    let _ = done.send(Err(error));
                    return;
                }
                Err(_) => {
                    let _ = done.send(Err(EndpointError(
                        "the new endpoint did not start in time".to_owned(),
                    )));
                    return;
                }
            };
            let swap = {
                let mut now = slot.lock().unwrap_or_else(PoisonError::into_inner);
                if now.closed {
                    Err(new)
                } else {
                    Ok(std::mem::replace(&mut now.endpoint, new))
                }
            };
            match swap {
                Ok(old) => {
                    old.close().await;
                    let _ = done.send(Ok(()));
                }
                Err(new) => {
                    // The network closed during the bind: the new endpoint
                    // takes no place and closes.
                    let _ = done.send(Err(EndpointError("the network closed".to_owned())));
                    new.close().await;
                }
            }
        });
        Box::pin(async move {
            swapped
                .await
                .map_err(|_| EndpointError("the new endpoint did not start".to_owned()))?
        })
    }
}

impl Network for IrohNetwork {
    fn device_key(&self) -> [u8; KEY_BYTES] {
        *self.endpoint().id().as_bytes()
    }

    fn online(&self) -> bool {
        (self.online)()
    }

    fn dial(
        &self,
        computer: [u8; KEY_BYTES],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        Box::pin(async move { dial_with_redials(self, computer, &route).await })
    }

    fn pairing_endpoint(
        &self,
        pairing_key: &iroh::SecretKey,
    ) -> BoxFuture<'_, Result<Box<dyn PairingEndpoint>, EndpointError>> {
        let key = pairing_key.clone();
        Box::pin(async move {
            let endpoint = endpoint_builder(key, &self.plan)?
                .bind()
                .await
                .map_err(|error| EndpointError(error.to_string()))?;
            Ok(
                Box::new(IrohPairingEndpoint(endpoint, self.plan.direct.clone()))
                    as Box<dyn PairingEndpoint>,
            )
        })
    }

    fn network_changed(&self) -> BoxFuture<'_, ()> {
        let endpoint = self.endpoint();
        Box::pin(async move { endpoint.network_change().await })
    }
}

/// The endpoint of one pairing: new for each pairing, so it knows no learned
/// route, and a refused Retry token is a failed dial (`Unreachable`).
struct IrohPairingEndpoint(iroh::Endpoint, Vec<SocketAddr>);

impl PairingEndpoint for IrohPairingEndpoint {
    fn connect(
        &self,
        computer: [u8; KEY_BYTES],
        route: Route,
    ) -> BoxFuture<'_, Result<Arc<dyn Connection>, Ending>> {
        Box::pin(async move {
            iroh_connect(&self.0, computer, &route, wire::PAIR_ALPN, &self.1)
                .await
                .map_err(|failure| match failure {
                    ConnectFailure::TokenRefused => Ending::Lost,
                    ConnectFailure::Ended(ending) => ending,
                })
        })
    }

    fn shut(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move { self.0.close().await })
    }
}

// ---------------------------------------------------------------------------
// A clock for tests

/// A clock that a test moves itself, so that no test waits real seconds.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use tokio::sync::oneshot;

    use super::{BoxFuture, Clock, millis};

    /// `now` is the monotonic time, the clock of each sleep; the wall clock
    /// is `now + wall_shift`, and the boot clock is `now + asleep`.
    #[derive(Default)]
    struct State {
        now: i64,
        wall_shift: i64,
        asleep: i64,
        sleepers: Vec<(i64, oneshot::Sender<()>)>,
    }

    /// The time moves only with [`ManualClock::advance`]. The wall clock can
    /// also jump alone ([`ManualClock::shift_wall`]), as the clock of a
    /// phone that the user or the network sets, and a sleep of the device
    /// moves the wall clock and the boot clock only ([`ManualClock::suspend`]).
    #[derive(Default)]
    pub struct ManualClock {
        state: Mutex<State>,
    }

    impl ManualClock {
        /// A clock at `now_ms`.
        pub fn new(now_ms: i64) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(State {
                    now: now_ms,
                    wall_shift: 0,
                    asleep: 0,
                    sleepers: Vec::new(),
                }),
            })
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Moves the time and ends each sleep that is due.
        pub fn advance(&self, by: Duration) {
            let mut state = self.state();
            state.now = state.now.saturating_add(millis(by));
            let now = state.now;
            let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut state.sleepers)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            state.sleepers = wait;
            drop(state);
            for (_, wake) in due {
                let _ = wake.send(());
            }
        }

        /// Moves the wall clock alone by `by` ms (back when negative). The
        /// monotonic clock, the boot clock and each sleep do not move.
        pub fn shift_wall(&self, by: i64) {
            let mut state = self.state();
            state.wall_shift = state.wall_shift.saturating_add(by);
        }

        /// The device sleeps for `by`: the wall clock and the boot clock
        /// move, the monotonic clock and each sleep do not (a monotonic
        /// clock of the OS can stop while the device sleeps).
        pub fn suspend(&self, by: Duration) {
            let mut state = self.state();
            state.wall_shift = state.wall_shift.saturating_add(millis(by));
            state.asleep = state.asleep.saturating_add(millis(by));
        }

        /// The time of the monotonic clock.
        pub fn mono_ms(&self) -> i64 {
            self.state().now
        }

        /// The sleeps that wait now. A sleep whose future was dropped does
        /// not count.
        pub fn sleepers(&self) -> usize {
            let mut state = self.state();
            state.sleepers.retain(|(_, wake)| !wake.is_closed());
            state.sleepers.len()
        }

        /// The end of each sleep that waits now, from now, in order.
        pub fn waits(&self) -> Vec<Duration> {
            let mut state = self.state();
            state.sleepers.retain(|(_, wake)| !wake.is_closed());
            let now = state.now;
            let mut waits: Vec<Duration> = state
                .sleepers
                .iter()
                .map(|(at, _)| super::until(now, *at))
                .collect();
            waits.sort();
            waits
        }

        /// Gives the other tasks of the runtime turns until `count` sleeps
        /// wait, with no real time. `false` when that does not occur.
        pub async fn until_sleepers(&self, count: usize) -> bool {
            for _ in 0..10_000 {
                if self.sleepers() >= count {
                    return true;
                }
                tokio::task::yield_now().await;
            }
            false
        }
    }

    impl Clock for ManualClock {
        fn now_ms(&self) -> i64 {
            let state = self.state();
            state.now.saturating_add(state.wall_shift)
        }

        fn monotonic_ms(&self) -> i64 {
            self.state().now
        }

        fn boot_ms(&self) -> i64 {
            let state = self.state();
            state.now.saturating_add(state.asleep)
        }

        fn sleep(&self, wait: Duration) -> BoxFuture<'static, ()> {
            let (wake, slept) = oneshot::channel();
            {
                let mut state = self.state();
                let at = state.now.saturating_add(millis(wait));
                if at <= state.now {
                    return Box::pin(async {});
                }
                state.sleepers.push((at, wake));
            }
            Box::pin(async move {
                let _ = slept.await;
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scripted [`Redial`]: each connect takes the next failure of the
    /// script, or connects when the script is empty (issue #638).
    struct Script {
        failures: Mutex<std::collections::VecDeque<ConnectFailure>>,
        renew_works: bool,
        log: Mutex<Vec<String>>,
    }

    impl Script {
        fn new(failures: Vec<ConnectFailure>, renew_works: bool) -> Self {
            Self {
                failures: Mutex::new(failures.into()),
                renew_works,
                log: Mutex::new(Vec::new()),
            }
        }

        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl Redial for Script {
        fn once<'a>(
            &'a self,
            _computer: [u8; KEY_BYTES],
            route: &'a Route,
        ) -> BoxFuture<'a, Result<Arc<dyn Connection>, ConnectFailure>> {
            self.log.lock().unwrap().push(format!("once {route:?}"));
            let next = self.failures.lock().unwrap().pop_front();
            Box::pin(async move {
                match next {
                    Some(failure) => Err(failure),
                    None => Ok(Arc::new(NoConnection) as Arc<dyn Connection>),
                }
            })
        }

        fn renew(&self) -> BoxFuture<'_, Result<(), EndpointError>> {
            self.log.lock().unwrap().push("renew".to_owned());
            let works = self.renew_works;
            Box::pin(async move {
                if works {
                    Ok(())
                } else {
                    Err(EndpointError("no bind".to_owned()))
                }
            })
        }
    }

    struct NoConnection;

    impl Connection for NoConnection {
        fn computer(&self) -> [u8; KEY_BYTES] {
            [0; KEY_BYTES]
        }
        fn relayed(&self) -> bool {
            true
        }
        fn relay(&self) -> Option<String> {
            None
        }
        fn open_bi(&self) -> BoxFuture<'_, Result<(SendStream, RecvStream), Ending>> {
            Box::pin(async { Err(Ending::Lost) })
        }
        fn accept_uni(&self) -> BoxFuture<'_, Result<RecvStream, Ending>> {
            Box::pin(async { Err(Ending::Lost) })
        }
        fn closed(&self) -> BoxFuture<'_, Ending> {
            Box::pin(async { Ending::Lost })
        }
        fn close(&self, _code: u32, _reason: &[u8]) {}
    }

    fn relay() -> Route {
        Route::Relay("https://relay.example".to_owned())
    }

    async fn dial_script(script: &Script) -> Result<(), Ending> {
        dial_with_redials(script, [7; KEY_BYTES], &relay())
            .await
            .map(|_| ())
    }

    #[tokio::test]
    async fn a_refused_retry_token_dials_again_at_once_one_time() {
        use ConnectFailure::TokenRefused;
        let script = Script::new(vec![TokenRefused], true);
        assert_eq!(dial_script(&script).await, Ok(()));
        let once = format!("once {:?}", relay());
        assert_eq!(script.log(), [once.clone(), once]);
    }

    #[tokio::test]
    async fn a_second_refused_token_makes_a_new_endpoint_that_dials_the_same_route() {
        use ConnectFailure::TokenRefused;
        let script = Script::new(vec![TokenRefused, TokenRefused], true);
        assert_eq!(dial_script(&script).await, Ok(()));
        let once = format!("once {:?}", relay());
        assert_eq!(
            script.log(),
            [once.clone(), once.clone(), "renew".to_owned(), once]
        );
    }

    #[tokio::test]
    async fn a_dial_with_redials_is_bounded() {
        use ConnectFailure::TokenRefused;
        let script = Script::new((0..10).map(|_| TokenRefused).collect(), true);
        assert_eq!(dial_script(&script).await, Err(Ending::Lost));
        assert_eq!(script.log().len(), 4, "3 connects and 1 new endpoint");
        assert_eq!(
            script.log().iter().filter(|step| *step == "renew").count(),
            1
        );
        // A new endpoint that does not start ends the dial.
        let script = Script::new((0..10).map(|_| TokenRefused).collect(), false);
        assert_eq!(dial_script(&script).await, Err(Ending::Lost));
        assert_eq!(script.log().len(), 3, "2 connects and the new endpoint");
    }

    #[tokio::test]
    async fn each_other_failure_ends_the_dial_at_once() {
        let closed = Ending::Closed {
            code: u64::from(CloseCode::NotPaired.code()),
            reason: Vec::new(),
        };
        for ending in [closed, Ending::Lost, Ending::Local] {
            let script = Script::new(vec![ConnectFailure::Ended(ending.clone())], true);
            assert_eq!(dial_script(&script).await, Err(ending));
            assert_eq!(script.log().len(), 1);
        }
    }

    #[test]
    fn only_the_transport_error_invalid_token_is_a_refused_token() {
        // Review of PR #642: another transport close (a failed TLS check, a
        // protocol violation, a refused connection) ends the dial at once,
        // with no redial and no new endpoint.
        use iroh::endpoint::{
            ApplicationClose, ConnectError, ConnectingError, ConnectionClose, ConnectionError,
            TransportError, TransportErrorCode,
        };
        let transport = |code: TransportErrorCode| {
            let close = ConnectionClose::from(TransportError::new(code, String::new()));
            ConnectError::from(ConnectingError::from(ConnectionError::ConnectionClosed(
                close,
            )))
        };
        assert!(token_refused(&transport(TransportErrorCode::INVALID_TOKEN)));
        for code in [
            TransportErrorCode::NO_ERROR,
            TransportErrorCode::PROTOCOL_VIOLATION,
            TransportErrorCode::CONNECTION_REFUSED,
            TransportErrorCode::crypto(0x2a),
        ] {
            let error = transport(code);
            assert!(!token_refused(&error), "{code:?}");
            assert_eq!(ending_of_connect(&error), Ending::Lost, "{code:?}");
        }
        // An application close with the same number is not a transport close.
        let application = ConnectError::from(ConnectingError::from(
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: iroh::endpoint::VarInt::from_u32(0xb),
                reason: Vec::new().into(),
            }),
        ));
        assert!(!token_refused(&application));
    }

    #[test]
    fn a_close_of_the_computer_during_the_connect_keeps_its_code() {
        // Issue #638: `iroh` 1.7 gives a close during the handshake as
        // `Connecting { ConnectionError }`. `NotPaired` then gives one result:
        // "not paired", not "no answer".
        use iroh::endpoint::{ApplicationClose, ConnectError, ConnectingError, ConnectionError};
        let code = CloseCode::NotPaired.code();
        let close = ConnectionError::ApplicationClosed(ApplicationClose {
            error_code: iroh::endpoint::VarInt::from_u32(code),
            reason: Vec::new().into(),
        });
        let error = ConnectError::from(ConnectingError::from(close));
        let ending = ending_of_connect(&error);
        assert_eq!(
            ending,
            Ending::Closed {
                code: u64::from(code),
                reason: Vec::new()
            }
        );
        assert_eq!(
            reason_for(&ending, true, "0.2.0"),
            (Reason::NotPaired, Next::Stop)
        );
        assert!(!token_refused(&error));
        // A reset during the connect is still "no answer".
        let reset = ConnectError::from(ConnectingError::from(ConnectionError::Reset));
        assert_eq!(ending_of_connect(&reset), Ending::Lost);
    }

    #[test]
    fn the_wait_doubles_from_one_second_to_thirty() {
        let waits: Vec<u64> = (0..8).map(|n| retry_wait(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(retry_wait(u32::MAX), wire::RETRY_MAX);
    }

    #[test]
    fn a_call_request_refuses_a_desktop_only_command_and_gives_a_change_an_id() {
        assert_eq!(
            CallRequest::new("no_such_command", Value::Null).unwrap_err(),
            CallError::DesktopOnly
        );
        let desktop_only = surface::COMMANDS.iter().find(|rule| !rule.phone()).unwrap();
        assert_eq!(
            CallRequest::new(desktop_only.name, Value::Null).unwrap_err(),
            CallError::DesktopOnly
        );
        let change = surface::COMMANDS
            .iter()
            .find(|rule| rule.phone() && rule.effect == Effect::Change)
            .unwrap();
        let request = CallRequest::new(change.name, serde_json::json!({})).unwrap();
        assert!(request.is_change());
        assert!(wire::is_request_id(request.request_id().unwrap()));
    }

    #[test]
    fn each_error_has_a_kind_of_the_core() {
        for error in [
            CallError::NotConnected,
            CallError::Lost,
            CallError::TimedOut,
            CallError::OutcomeUnknown,
            CallError::DesktopOnly,
            CallError::NeedsProof,
            CallError::TooLarge,
            CallError::BadAnswer,
            CallError::DuplicateRequest,
            CallError::NoRandom,
        ] {
            assert!(
                ["unavailable", "invalid", "internal"].contains(&error.kind()),
                "{error:?}"
            );
            assert!(!error.message().is_empty());
        }
        assert_eq!(CallError::OutcomeUnknown.message(), OUTCOME_UNKNOWN);
    }
}
