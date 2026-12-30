//! The protocol between a phone and the computer (`docs/design-phone.md`,
//! sections 6.5 and 7): the ALPNs, the frames, the framing, the limits, the
//! close codes, the time limits and the version range.
//!
//! One frame is a length (4 bytes, big endian) and JSON. The reader checks the
//! length before it reserves memory, and the memory of a body grows only with
//! the bytes that arrive. A reader ignores a field that it does not know. A
//! frame `type` that it does not know is a [`FrameError`] whose close code is
//! [`CloseCode::BadFrame`].
//!
//! `Debug` of [`Call`], [`Reply`] and [`Push`] shows the name and the size,
//! never the content. No error of this module holds the content of a frame.

use std::fmt;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::hex;
use crate::view::UpdateSide;

// ---------------------------------------------------------------------------
// ALPNs and the version (sections 7.1 and 7.5)

/// One pairing (section 8). A device that is not paired may open it, while a
/// pairing code is alive.
pub const PAIR_ALPN: &[u8] = b"aichatrooms/pair/1";

/// Each connection of a paired phone.
pub const REMOTE_ALPN: &[u8] = b"aichatrooms/remote/1";

/// The protocol number of this build. A change that removes, renames or
/// changes a frame, a command, an event or a field raises it. A change that
/// only adds keeps it (section 7.5). `tests/remote_surface.rs` keeps the
/// snapshot `remote/surface.snapshot.txt` in step with it.
pub const PROTOCOL: u32 = 1;

/// The oldest protocol number of a phone that the computer accepts.
pub const OLDEST_PROTOCOL: u32 = 1;

// The build fails when the oldest accepted protocol is newer than this one.
const _: () = assert!(OLDEST_PROTOCOL <= PROTOCOL);

/// The computer: the protocol number in use with a phone that sent `phone`,
/// or the side that must update.
///
/// # Errors
///
/// Returns the [`UpdateSide`] when `phone` is outside
/// `OLDEST_PROTOCOL..=PROTOCOL`.
pub fn protocol_in_use(phone: u32) -> Result<u32, UpdateSide> {
    if phone < OLDEST_PROTOCOL {
        Err(UpdateSide::Phone)
    } else if phone > PROTOCOL {
        Err(UpdateSide::Computer)
    } else {
        Ok(phone)
    }
}

/// What the computer says in the reason of a [`CloseCode::Version`] close,
/// as JSON. The phone reads from it which side must update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerVersion {
    pub oldest_protocol: u32,
    pub protocol: u32,
    pub app_version: String,
}

impl ComputerVersion {
    /// The version of this build.
    pub fn of_this_build(app_version: &str) -> Self {
        Self {
            oldest_protocol: OLDEST_PROTOCOL,
            protocol: PROTOCOL,
            app_version: app_version.to_owned(),
        }
    }

    /// The phone: the side that must update for a phone with the protocol
    /// `phone`, or `None` when the numbers fit.
    pub fn side_for(&self, phone: u32) -> Option<UpdateSide> {
        if phone < self.oldest_protocol {
            Some(UpdateSide::Phone)
        } else if phone > self.protocol {
            Some(UpdateSide::Computer)
        } else {
            None
        }
    }
}

/// An app version that is not `major.minor.patch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionError;

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the app version is not of the form major.minor.patch")
    }
}

impl std::error::Error for VersionError {}

/// The major and minor number of an app version such as `0.2.4` or
/// `0.3.0-beta.1`.
fn major_minor(version: &str) -> Result<(u64, u64), VersionError> {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.');
    let mut number = || -> Result<u64, VersionError> {
        parts
            .next()
            .and_then(|part| part.parse().ok())
            .ok_or(VersionError)
    };
    let major = number()?;
    let minor = number()?;
    number()?;
    if parts.next().is_some() {
        return Err(VersionError);
    }
    Ok((major, minor))
}

/// The UI types (section 7.5): the phone and the computer must have the same
/// major and minor version. `None` when they do; else the side with the older
/// version must update.
///
/// # Errors
///
/// Returns [`VersionError`] when a version is not `major.minor.patch`.
pub fn app_version_side(phone: &str, computer: &str) -> Result<Option<UpdateSide>, VersionError> {
    let phone = major_minor(phone)?;
    let computer = major_minor(computer)?;
    Ok(match phone.cmp(&computer) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Less => Some(UpdateSide::Phone),
        std::cmp::Ordering::Greater => Some(UpdateSide::Computer),
    })
}

// ---------------------------------------------------------------------------
// Limits (sections 6.1, 6.5 and 7.1)

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// The bytes of the length in front of each frame.
pub const LENGTH_BYTES: usize = 4;

/// The largest frame of the control stream.
pub const CONTROL_FRAME_MAX: usize = 64 * KIB;

/// The largest frame of a pairing.
pub const PAIR_FRAME_MAX: usize = 4 * KIB;

/// The largest arguments of a call, as JSON.
pub const CALL_ARGS_MAX: usize = 4 * MIB;

/// The largest answer of a call, as JSON. A larger one gives `invalid` with
/// [`ANSWER_TOO_LARGE`].
pub const REPLY_VALUE_MAX: usize = 8 * MIB;

/// The largest payload of one event, as JSON. A larger event becomes a
/// `core://resync` for the phone.
pub const EVENT_PAYLOAD_MAX: usize = MIB;

/// The room for the rest of a frame around the arguments, the answer or the
/// payload: the names, the IDs and the confirmation.
pub const ENVELOPE_MAX: usize = 64 * KIB;

/// The largest frame of a call stream from the phone.
pub const CALL_FRAME_MAX: usize = CALL_ARGS_MAX + ENVELOPE_MAX;

/// The largest frame of a call stream from the computer.
pub const REPLY_FRAME_MAX: usize = REPLY_VALUE_MAX + ENVELOPE_MAX;

/// The largest frame of the event stream.
pub const PUSH_FRAME_MAX: usize = EVENT_PAYLOAD_MAX + ENVELOPE_MAX;

/// At most this many calls of one phone run at the same time (section 6.1).
pub const MAX_CALLS: u32 = 32;

/// The bidirectional streams that the computer permits from one phone: the
/// control stream and [`MAX_CALLS`] calls.
pub const MAX_BIDI_STREAMS: u32 = MAX_CALLS + 1;

/// The longest request ID of a change (section 6.4).
pub const REQUEST_ID_MAX: usize = 64;

// ---------------------------------------------------------------------------
// Time limits (section 7.4)

/// A dial with the relay that the phone knows.
pub const DIAL_WITH_RELAY: Duration = Duration::from_secs(5);

/// A dial with the lookup service, after the dial with the relay failed.
pub const DIAL_WITH_LOOKUP: Duration = Duration::from_secs(20);

/// From `Hello` to `Welcome`.
pub const HELLO_TO_WELCOME: Duration = Duration::from_secs(10);

/// A read with no answer. Then the phone says "try again". `list_models` and
/// `list_sessions` keep their own limits. A change has no limit while the
/// connection is alive.
pub const READ_WITH_NO_ANSWER: Duration = Duration::from_secs(60);

/// A keep-alive on a connection with no traffic.
pub const KEEP_ALIVE: Duration = Duration::from_secs(5);

/// The end of a connection with no traffic.
pub const IDLE_END: Duration = Duration::from_secs(20);

/// The first wait between two tries. It doubles up to [`RETRY_MAX`]. A change
/// of the network, or the app in front, tries at once.
pub const RETRY_FIRST: Duration = Duration::from_secs(1);

/// The longest wait between two tries.
pub const RETRY_MAX: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Close codes (section 7.3)

/// The application close code of a connection on [`REMOTE_ALPN`]. A stable
/// number on the wire: an older phone reads the code of a newer computer.
/// Never renumber.
///
/// The wire carries only [`CloseCode::code`]. The serde names exist for the
/// snapshot of section 7.5: `sample.rs` reads the list of the variants from
/// serde, so a new variant changes the snapshot also when nobody adds it to
/// [`CloseCode::ALL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseCode {
    /// The computer does not have this phone in its list, or removed it.
    NotPaired,
    /// The protocol numbers do not fit. The reason is a [`ComputerVersion`]
    /// as JSON.
    Version,
    /// Remote access is off on the computer.
    RemoteOff,
    /// A newer connection of the same phone is open.
    Replaced,
    /// The app on the computer stops. The reason is [`STOPPING_FOR_UPDATE`]
    /// before a restart for an update, else empty.
    Stopping,
    /// A frame was too large, cut, or not a frame of this protocol.
    BadFrame,
}

/// The reason of a [`CloseCode::Stopping`] close before a restart for an
/// update (`docs/design-updater.md`, section 7.2).
pub const STOPPING_FOR_UPDATE: &[u8] = b"update";

impl CloseCode {
    /// Each close code, in the order of its number.
    pub const ALL: [Self; 6] = [
        Self::NotPaired,
        Self::Version,
        Self::RemoteOff,
        Self::Replaced,
        Self::Stopping,
        Self::BadFrame,
    ];

    /// The number on the wire.
    pub const fn code(self) -> u32 {
        match self {
            Self::NotPaired => 1,
            Self::Version => 2,
            Self::RemoteOff => 3,
            Self::Replaced => 4,
            Self::Stopping => 5,
            Self::BadFrame => 6,
        }
    }

    /// The close code of a number, or `None` for a number that this build
    /// does not know.
    pub fn from_code(code: u64) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|close| u64::from(close.code()) == code)
    }

    /// `true` when the phone tries again by itself. Else the phone stops and
    /// tries again only when the user asks, or when the app comes to the
    /// front.
    pub const fn tries_again(self) -> bool {
        matches!(self, Self::Stopping)
    }
}

// ---------------------------------------------------------------------------
// Texts of the bridge (section 6.1, 6.5 and 7.5)

/// The message of `invalid` for a command that a phone cannot call.
pub const DESKTOP_ONLY: &str = "This action works only at the computer.";

/// The message of `invalid` for an answer over [`REPLY_VALUE_MAX`].
pub const ANSWER_TOO_LARGE: &str = "The answer is too large for the phone.";

/// The message of `invalid` from a computer that does not know a command.
pub const NEEDS_NEWER_COMPUTER: &str = "The computer needs a newer version of the app.";

// ---------------------------------------------------------------------------
// The frames (section 7.2)

/// A frame of the phone on the control stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FromPhone {
    /// The first frame. The name of the phone comes from the pairing only.
    Hello { protocol: u32, app_version: String },
    /// The room that the phone shows (`None`: no room), and if the app is in
    /// front and not locked (section 6.3).
    Interest { room: Option<String>, front: bool },
    /// The phone gave the event with this `seq` to its UI (section 6.3).
    Ack { seq: u64 },
    /// The user removed the computer in the phone (section 8.4).
    Unpair,
    /// Remove another phone, by its short key (section 8.4). The
    /// confirmation is [`Confirmation::for_remove_phone`].
    RemovePhone {
        phone: String,
        confirmation: Confirmation,
    },
    /// Turn remote access off (section 8.4). The confirmation is
    /// [`Confirmation::for_turn_off`].
    TurnOff { confirmation: Confirmation },
}

/// The command name in the confirmation of [`FromPhone::RemovePhone`]. It is
/// not a command of `command_list.rs`: the frame is a control frame.
pub const REMOVE_PHONE_COMMAND: &str = "remove_phone";

/// The command name in the confirmation of [`FromPhone::TurnOff`].
pub const TURN_OFF_COMMAND: &str = "turn_off_remote_access";

/// The proof of the user for a risky action (section 16.1). The phone Rust
/// makes it after the prompt of the OS, for one request ID, one command and
/// one set of arguments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    pub request_id: String,
    pub command: String,
    /// [`args_hash`] of the arguments.
    pub args_hash: String,
}

impl Confirmation {
    /// The confirmation of one call.
    pub fn for_call(request_id: &str, command: &str, args: &Value) -> Self {
        Self {
            request_id: request_id.to_owned(),
            command: command.to_owned(),
            args_hash: args_hash(args),
        }
    }

    /// `true` when this confirmation names exactly this request ID, this
    /// command and these arguments.
    pub fn matches(&self, request_id: &str, command: &str, args: &Value) -> bool {
        self.request_id == request_id
            && self.command == command
            && self.args_hash == args_hash(args)
    }

    /// The arguments of [`REMOVE_PHONE_COMMAND`]: `{"phone": "<short key>"}`.
    pub fn remove_phone_args(phone: &str) -> Value {
        serde_json::json!({ "phone": phone })
    }

    /// The arguments of [`TURN_OFF_COMMAND`]: `{}`.
    pub fn turn_off_args() -> Value {
        Value::Object(serde_json::Map::new())
    }

    /// The confirmation of [`FromPhone::RemovePhone`]. A control frame has no
    /// call around it, so `request_id` is a new random ID
    /// ([`new_request_id`]). The computer refuses an ID that it saw before in
    /// this boot.
    pub fn for_remove_phone(request_id: &str, phone: &str) -> Self {
        Self::for_call(
            request_id,
            REMOVE_PHONE_COMMAND,
            &Self::remove_phone_args(phone),
        )
    }

    /// The confirmation of [`FromPhone::TurnOff`], with a new random request
    /// ID as for [`Confirmation::for_remove_phone`].
    pub fn for_turn_off(request_id: &str) -> Self {
        Self::for_call(request_id, TURN_OFF_COMMAND, &Self::turn_off_args())
    }

    /// The computer: `true` when this is the confirmation of a
    /// `RemovePhone` of `phone`, with a request ID of the allowed form.
    pub fn confirms_remove_phone(&self, phone: &str) -> bool {
        is_request_id(&self.request_id)
            && self.matches(
                &self.request_id,
                REMOVE_PHONE_COMMAND,
                &Self::remove_phone_args(phone),
            )
    }

    /// The computer: `true` when this is the confirmation of a `TurnOff`,
    /// with a request ID of the allowed form.
    pub fn confirms_turn_off(&self) -> bool {
        is_request_id(&self.request_id)
            && self.matches(&self.request_id, TURN_OFF_COMMAND, &Self::turn_off_args())
    }
}

/// A frame of the computer on the control stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FromComputer {
    /// The answer to `Hello`. `protocol` is the number in use. A new
    /// `boot_id` means that the app restarted and the ledger is gone
    /// (section 6.4).
    Welcome {
        protocol: u32,
        app_version: String,
        computer_name: String,
        boot_id: String,
    },
    /// The computer removed this phone after an `Unpair`.
    Unpaired,
}

/// The one frame of the phone on a call stream.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    /// The name of a command of `command_list.rs`.
    pub command: String,
    /// The arguments, with the names that the UI gives them (camelCase).
    pub args: Value,
    /// Each change has one (section 6.4). A change with none is `invalid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The proof of the user for a risky call (section 16.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Confirmation>,
}

/// The one frame of the computer on a call stream.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Reply {
    /// The answer of the command, unchanged.
    Done { value: Value },
    /// The `CommandError` of the command, or a refusal of the bridge.
    Failed { kind: String, message: String },
}

/// A frame of the computer on the event stream.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Push {
    /// An event of the core, with the payload that the window gets.
    Event {
        seq: u64,
        name: String,
        payload: Value,
    },
    /// A notice for the phone (section 17): never a message body, a tool
    /// input or a path.
    Notice {
        seq: u64,
        kind: String,
        /// The ID of the room of the notice (issue #599): the phone decides
        /// "this room is in front" by it, not by the name, because two rooms
        /// can have one name. `None` for a notice of the computer (a new
        /// phone, a removal), whose `roomName` is the name of the computer.
        #[serde(default)]
        room_id: Option<String>,
        room_name: String,
        member_name: Option<String>,
        count: u32,
    },
}

/// The bytes of a JSON value, for `Debug`.
fn json_size(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len())
}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call")
            .field("command", &self.command)
            .field("args_bytes", &json_size(&self.args))
            .field("request_id", &self.request_id)
            .field("confirmed", &self.confirmation.is_some())
            .finish()
    }
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Done { value } => f
                .debug_struct("Done")
                .field("value_bytes", &json_size(value))
                .finish(),
            Self::Failed { kind, message } => f
                .debug_struct("Failed")
                .field("kind", kind)
                .field("message_bytes", &message.len())
                .finish(),
        }
    }
}

impl fmt::Debug for Push {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Event { seq, name, payload } => f
                .debug_struct("Event")
                .field("seq", seq)
                .field("name", name)
                .field("payload_bytes", &json_size(payload))
                .finish(),
            Self::Notice {
                seq, kind, count, ..
            } => f
                .debug_struct("Notice")
                .field("seq", seq)
                .field("kind", kind)
                .field("count", count)
                .finish_non_exhaustive(),
        }
    }
}

// ---------------------------------------------------------------------------
// Request IDs and the hash of the arguments (sections 6.4 and 16.1)

/// A new random request ID: 32 lowercase hex characters.
///
/// # Errors
///
/// Returns the error of the random source of the OS.
pub fn new_request_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    Ok(hex::encode(&bytes))
}

/// `true` for a request ID that the computer accepts: 1 to
/// [`REQUEST_ID_MAX`] characters of `A-Z`, `a-z`, `0-9`, `-` and `_`.
pub fn is_request_id(id: &str) -> bool {
    (1..=REQUEST_ID_MAX).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The canonical JSON of a value: the keys of each object in the order of
/// their bytes, no white space, strings and numbers as `serde_json` writes
/// them. It does not depend on the order of the keys in a map, so both
/// sides get the same text from the same value.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
        // A scalar has one form in `serde_json`.
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// SHA-256 of the canonical JSON of the arguments, as lowercase hex.
pub fn args_hash(args: &Value) -> String {
    hex::encode(&Sha256::digest(canonical_json(args).as_bytes()))
}

// ---------------------------------------------------------------------------
// The framing (section 7.1)

/// The most that a read asks the stream for at one time, and so the most
/// that the buffer grows before bytes arrive.
const CHUNK: usize = 64 * KIB;

/// The kind of a JSON fault, with no content of the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonFault {
    /// The bytes are not JSON.
    Syntax,
    /// JSON, but not a frame of this protocol: an unknown `type`, a missing
    /// field, a wrong type of a value.
    Data,
    /// The JSON ends too early.
    Eof,
    /// The value could not be written as JSON.
    Write,
}

/// Why a frame could not be read or written. It never holds the content of
/// the frame, so it can go into a log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The stream ended before the first byte of a frame: the other side
    /// finished it.
    Ended,
    /// The stream ended inside a frame.
    Cut { got: usize, wanted: usize },
    /// The length is larger than the limit of this stream.
    TooLarge { len: usize, max: usize },
    /// [`decode`] only: bytes follow the whole frame.
    Trailing { extra: usize },
    /// The body is not a frame of this protocol.
    BadJson {
        fault: JsonFault,
        line: usize,
        column: usize,
    },
    /// The stream failed.
    Io(std::io::ErrorKind),
}

impl FrameError {
    fn json(error: &serde_json::Error, writing: bool) -> Self {
        use serde_json::error::Category;
        let fault = if writing {
            JsonFault::Write
        } else {
            match error.classify() {
                Category::Syntax => JsonFault::Syntax,
                Category::Eof => JsonFault::Eof,
                Category::Data | Category::Io => JsonFault::Data,
            }
        };
        Self::BadJson {
            fault,
            line: error.line(),
            column: error.column(),
        }
    }

    /// The close code for this error when it comes from the other side, or
    /// `None` when the connection itself failed.
    pub fn close_code(&self) -> Option<CloseCode> {
        match self {
            Self::Cut { .. }
            | Self::TooLarge { .. }
            | Self::Trailing { .. }
            | Self::BadJson { .. } => Some(CloseCode::BadFrame),
            Self::Ended | Self::Io(_) => None,
        }
    }
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended => write!(f, "the stream ended"),
            Self::Cut { got, wanted } => write!(
                f,
                "the stream ended inside a frame, after {got} of {wanted} bytes"
            ),
            Self::TooLarge { len, max } => {
                write!(
                    f,
                    "a frame of {len} bytes is larger than the limit of {max} bytes"
                )
            }
            Self::Trailing { extra } => {
                write!(f, "{extra} bytes follow the frame")
            }
            Self::BadJson {
                fault,
                line,
                column,
            } => write!(
                f,
                "the frame is not a frame of this protocol ({fault:?} at line {line}, column {column})"
            ),
            Self::Io(kind) => write!(f, "the stream failed: {kind}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// One frame as bytes: the length, then the JSON.
///
/// # Errors
///
/// Returns [`FrameError::TooLarge`] when the JSON is larger than `max`, so
/// that a writer never sends a frame that the reader refuses.
pub fn encode<T: Serialize>(frame: &T, max: usize) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(frame).map_err(|error| FrameError::json(&error, true))?;
    let len = u32::try_from(body.len())
        .ok()
        .filter(|_| body.len() <= max)
        .ok_or(FrameError::TooLarge {
            len: body.len(),
            max,
        })?;
    let mut bytes = Vec::with_capacity(LENGTH_BYTES + body.len());
    bytes.extend_from_slice(&len.to_be_bytes());
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

/// One whole frame from bytes, with nothing after it.
///
/// # Errors
///
/// Returns a [`FrameError`] for a cut frame, a length over `max`, bytes after
/// the frame, or JSON that is not a `T`.
pub fn decode<T: DeserializeOwned>(bytes: &[u8], max: usize) -> Result<T, FrameError> {
    let Some((header, body)) = bytes.split_first_chunk::<LENGTH_BYTES>() else {
        return Err(if bytes.is_empty() {
            FrameError::Ended
        } else {
            FrameError::Cut {
                got: bytes.len(),
                wanted: LENGTH_BYTES,
            }
        });
    };
    let len = checked_len(*header, max)?;
    if body.len() < len {
        return Err(FrameError::Cut {
            got: body.len(),
            wanted: len,
        });
    }
    if body.len() > len {
        return Err(FrameError::Trailing {
            extra: body.len() - len,
        });
    }
    serde_json::from_slice(body).map_err(|error| FrameError::json(&error, false))
}

fn checked_len(header: [u8; LENGTH_BYTES], max: usize) -> Result<usize, FrameError> {
    let len = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
    if len > max {
        return Err(FrameError::TooLarge { len, max });
    }
    Ok(len)
}

fn io_error(error: &std::io::Error) -> FrameError {
    FrameError::Io(error.kind())
}

/// Reads one frame of at most `max` bytes of JSON.
///
/// # Errors
///
/// Returns [`FrameError::Ended`] when the stream ends before the frame, and
/// another [`FrameError`] for a cut frame, a length over `max`, JSON that is
/// not a `T`, or a failed stream.
pub async fn read_frame<T, R>(reader: &mut R, max: usize) -> Result<T, FrameError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; LENGTH_BYTES];
    let mut got = 0;
    while got < LENGTH_BYTES {
        let Some(slot) = header.get_mut(got..) else {
            break;
        };
        match reader.read(slot).await.map_err(|e| io_error(&e))? {
            0 if got == 0 => return Err(FrameError::Ended),
            0 => {
                return Err(FrameError::Cut {
                    got,
                    wanted: LENGTH_BYTES,
                });
            }
            n => got += n,
        }
    }
    let len = checked_len(header, max)?;
    let body = read_body(reader, len).await?;
    serde_json::from_slice(&body).map_err(|error| FrameError::json(&error, false))
}

/// Reads `len` bytes, and asks for at most [`CHUNK`] bytes more than have
/// arrived. A peer that claims a large length and sends little costs little.
async fn read_body<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: usize,
) -> Result<Vec<u8>, FrameError> {
    let mut body = Vec::new();
    while body.len() < len {
        let start = body.len();
        let step = (len - start).min(CHUNK);
        body.resize(start + step, 0);
        let read = match body.get_mut(start..) {
            Some(slot) => reader.read(slot).await,
            None => Ok(0),
        };
        match read {
            Ok(0) => {
                return Err(FrameError::Cut {
                    got: start,
                    wanted: len,
                });
            }
            Ok(n) => body.truncate(start + n),
            Err(error) => return Err(io_error(&error)),
        }
    }
    Ok(body)
}

/// Writes one frame of at most `max` bytes of JSON.
///
/// # Errors
///
/// Returns a [`FrameError`] when the frame is larger than `max` or the stream
/// fails.
pub async fn write_frame<T, W>(writer: &mut W, frame: &T, max: usize) -> Result<(), FrameError>
where
    T: Serialize,
    W: AsyncWrite + Unpin,
{
    let bytes = encode(frame, max)?;
    writer.write_all(&bytes).await.map_err(|e| io_error(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hello() -> FromPhone {
        FromPhone::Hello {
            protocol: PROTOCOL,
            app_version: "0.2.0".into(),
        }
    }

    #[test]
    fn the_alpns_the_numbers_and_the_close_codes_are_fixed() {
        // An older phone reads the codes of a newer computer: never renumber.
        assert_eq!(PAIR_ALPN, b"aichatrooms/pair/1");
        assert_eq!(REMOTE_ALPN, b"aichatrooms/remote/1");
        let codes: Vec<u32> = CloseCode::ALL.iter().map(|c| c.code()).collect();
        assert_eq!(codes, [1, 2, 3, 4, 5, 6]);
        for close in CloseCode::ALL {
            assert_eq!(CloseCode::from_code(u64::from(close.code())), Some(close));
        }
        assert_eq!(CloseCode::from_code(0), None);
        assert_eq!(CloseCode::from_code(7), None);
        let again: Vec<CloseCode> = CloseCode::ALL
            .into_iter()
            .filter(|c| c.tries_again())
            .collect();
        assert_eq!(again, [CloseCode::Stopping]);
    }

    #[test]
    fn the_limits_are_those_of_the_design() {
        assert_eq!(CONTROL_FRAME_MAX, 65_536);
        assert_eq!(PAIR_FRAME_MAX, 4_096);
        assert_eq!(CALL_ARGS_MAX, 4 * 1_048_576);
        assert_eq!(REPLY_VALUE_MAX, 8 * 1_048_576);
        assert_eq!(EVENT_PAYLOAD_MAX, 1_048_576);
        assert_eq!(MAX_BIDI_STREAMS, 33);
        assert!(RETRY_FIRST < RETRY_MAX && KEEP_ALIVE < IDLE_END);
    }

    #[test]
    fn the_frames_have_the_wire_shape() {
        assert_eq!(
            serde_json::to_value(hello()).unwrap(),
            json!({ "type": "hello", "protocol": 1, "appVersion": "0.2.0" })
        );
        let confirmation = Confirmation::for_turn_off("r1");
        assert_eq!(
            serde_json::to_value(FromPhone::TurnOff {
                confirmation: confirmation.clone()
            })
            .unwrap(),
            json!({ "type": "turnOff", "confirmation": {
                "requestId": "r1", "command": "turn_off_remote_access",
                "argsHash": args_hash(&json!({})),
            }})
        );
        assert_eq!(
            serde_json::to_value(FromPhone::RemovePhone {
                phone: "0011aabb".into(),
                confirmation: Confirmation::for_remove_phone("r2", "0011aabb"),
            })
            .unwrap(),
            json!({ "type": "removePhone", "phone": "0011aabb", "confirmation": {
                "requestId": "r2", "command": "remove_phone",
                "argsHash": args_hash(&json!({ "phone": "0011aabb" })),
            }})
        );
        assert_eq!(
            serde_json::to_value(FromPhone::Interest {
                room: None,
                front: true
            })
            .unwrap(),
            json!({ "type": "interest", "room": null, "front": true })
        );
        assert_eq!(
            serde_json::to_value(FromComputer::Welcome {
                protocol: 1,
                app_version: "0.2.0".into(),
                computer_name: "Desk".into(),
                boot_id: "b".into(),
            })
            .unwrap(),
            json!({ "type": "welcome", "protocol": 1, "appVersion": "0.2.0",
                    "computerName": "Desk", "bootId": "b" })
        );
        assert_eq!(
            serde_json::to_value(Call {
                command: "list_rooms".into(),
                args: json!({}),
                request_id: None,
                confirmation: None,
            })
            .unwrap(),
            json!({ "command": "list_rooms", "args": {} })
        );
        assert_eq!(
            serde_json::to_value(Reply::Failed {
                kind: "invalid".into(),
                message: DESKTOP_ONLY.into()
            })
            .unwrap(),
            json!({ "type": "failed", "kind": "invalid", "message": DESKTOP_ONLY })
        );
        assert_eq!(
            serde_json::to_value(Push::Notice {
                seq: 3,
                kind: "approval".into(),
                room_id: Some("room-1".into()),
                room_name: "r".into(),
                member_name: None,
                count: 1,
            })
            .unwrap(),
            json!({ "type": "notice", "seq": 3, "kind": "approval", "roomId": "room-1",
                    "roomName": "r", "memberName": null, "count": 1 })
        );
        // A frame with no `roomId` (an earlier build) still reads.
        let old: Push = serde_json::from_value(json!({ "type": "notice", "seq": 3,
            "kind": "approval", "roomName": "r", "memberName": null, "count": 1 }))
        .unwrap();
        assert!(matches!(old, Push::Notice { room_id: None, .. }));
    }

    #[test]
    fn a_reader_ignores_an_unknown_field_and_refuses_an_unknown_type() {
        let known = br#"{"type":"ack","seq":4,"later":true}"#;
        let framed = [
            &u32::try_from(known.len()).unwrap().to_be_bytes()[..],
            known,
        ]
        .concat();
        assert_eq!(
            decode::<FromPhone>(&framed, CONTROL_FRAME_MAX),
            Ok(FromPhone::Ack { seq: 4 })
        );

        let unknown = encode(&json!({ "type": "fly", "secret": "do-not-log" }), 1024).unwrap();
        let error = decode::<FromPhone>(&unknown, CONTROL_FRAME_MAX).unwrap_err();
        assert!(
            matches!(
                error,
                FrameError::BadJson {
                    fault: JsonFault::Data,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.close_code(), Some(CloseCode::BadFrame));
        assert!(!error.to_string().contains("do-not-log"), "{error}");
        assert!(!error.to_string().contains("fly"), "{error}");
    }

    #[test]
    fn a_length_that_is_too_large_is_refused_before_the_body() {
        let framed = encode(&hello(), CONTROL_FRAME_MAX).unwrap();
        let error = decode::<FromPhone>(&framed, 10).unwrap_err();
        assert!(
            matches!(error, FrameError::TooLarge { max: 10, .. }),
            "{error:?}"
        );
        assert_eq!(error.close_code(), Some(CloseCode::BadFrame));
        // The writer refuses it too, so it never sends what the reader refuses.
        assert!(matches!(
            encode(&hello(), 10),
            Err(FrameError::TooLarge { max: 10, .. })
        ));
    }

    #[test]
    fn the_confirmations_of_the_control_frames_name_their_action() {
        let id = new_request_id().unwrap();
        let remove = Confirmation::for_remove_phone(&id, "0011aabb");
        assert!(remove.confirms_remove_phone("0011aabb"));
        assert!(!remove.confirms_remove_phone("0011aabc"));
        assert!(!remove.confirms_turn_off());
        let off = Confirmation::for_turn_off(&id);
        assert!(off.confirms_turn_off());
        assert!(!off.confirms_remove_phone("0011aabb"));
        // A confirmation of a call never confirms a control frame.
        let call = Confirmation::for_call(&id, "delete_room", &json!({}));
        assert!(!call.confirms_turn_off());
        // A request ID that is not of the allowed form is refused.
        assert!(!Confirmation::for_turn_off("").confirms_turn_off());
        assert!(!Confirmation::for_turn_off("a b").confirms_turn_off());
    }

    #[test]
    fn bytes_after_a_whole_frame_are_their_own_error() {
        let mut framed = encode(&hello(), CONTROL_FRAME_MAX).unwrap();
        framed.extend_from_slice(b"xy");
        let error = decode::<FromPhone>(&framed, CONTROL_FRAME_MAX).unwrap_err();
        assert_eq!(error, FrameError::Trailing { extra: 2 });
        assert_eq!(error.close_code(), Some(CloseCode::BadFrame));
        assert_eq!(error.to_string(), "2 bytes follow the frame");
    }

    #[test]
    fn a_cut_frame_is_an_error() {
        let framed = encode(&hello(), CONTROL_FRAME_MAX).unwrap();
        let cut = &framed[..framed.len() - 1];
        let error = decode::<FromPhone>(cut, CONTROL_FRAME_MAX).unwrap_err();
        assert!(matches!(error, FrameError::Cut { .. }), "{error:?}");
        assert_eq!(error.close_code(), Some(CloseCode::BadFrame));
        assert_eq!(
            decode::<FromPhone>(&framed[..2], CONTROL_FRAME_MAX),
            Err(FrameError::Cut { got: 2, wanted: 4 })
        );
        assert_eq!(
            decode::<FromPhone>(&[], CONTROL_FRAME_MAX),
            Err(FrameError::Ended)
        );
        let mut long = framed.clone();
        long.push(b' ');
        assert!(decode::<FromPhone>(&long, CONTROL_FRAME_MAX).is_err());
    }

    #[tokio::test]
    async fn the_stream_reader_reads_frames_and_finds_each_fault() {
        let mut bytes = encode(&hello(), CONTROL_FRAME_MAX).unwrap();
        bytes.extend(encode(&FromPhone::Unpair, CONTROL_FRAME_MAX).unwrap());
        let mut reader = bytes.as_slice();
        assert_eq!(
            read_frame::<FromPhone, _>(&mut reader, CONTROL_FRAME_MAX).await,
            Ok(hello())
        );
        assert_eq!(
            read_frame::<FromPhone, _>(&mut reader, CONTROL_FRAME_MAX).await,
            Ok(FromPhone::Unpair)
        );
        assert_eq!(
            read_frame::<FromPhone, _>(&mut reader, CONTROL_FRAME_MAX).await,
            Err(FrameError::Ended)
        );

        // A claim of 4 GiB with ten bytes behind it: refused by the limit.
        let mut claim = u32::MAX.to_be_bytes().to_vec();
        claim.extend_from_slice(b"0123456789");
        let error = read_frame::<Value, _>(&mut claim.as_slice(), CALL_FRAME_MAX)
            .await
            .unwrap_err();
        assert!(matches!(error, FrameError::TooLarge { .. }), "{error:?}");

        // Within the limit, the reader waits for the bytes and grows with them.
        let mut short = u32::try_from(CALL_ARGS_MAX).unwrap().to_be_bytes().to_vec();
        short.extend_from_slice(b"0123456789");
        let error = read_frame::<Value, _>(&mut short.as_slice(), CALL_FRAME_MAX)
            .await
            .unwrap_err();
        assert_eq!(
            error,
            FrameError::Cut {
                got: 10,
                wanted: CALL_ARGS_MAX
            }
        );

        let mut half_header: &[u8] = &[0, 0];
        assert_eq!(
            read_frame::<Value, _>(&mut half_header, 10).await,
            Err(FrameError::Cut { got: 2, wanted: 4 })
        );
    }

    #[tokio::test]
    async fn the_stream_writer_refuses_a_frame_over_the_limit() {
        let mut out = Vec::new();
        write_frame(&mut out, &FromPhone::Unpair, CONTROL_FRAME_MAX)
            .await
            .unwrap();
        assert_eq!(
            decode::<FromPhone>(&out, CONTROL_FRAME_MAX),
            Ok(FromPhone::Unpair)
        );
        let big = Push::Event {
            seq: 1,
            name: "room://changed".into(),
            payload: Value::String("x".repeat(EVENT_PAYLOAD_MAX + ENVELOPE_MAX)),
        };
        let mut sink = Vec::new();
        assert!(matches!(
            write_frame(&mut sink, &big, PUSH_FRAME_MAX).await,
            Err(FrameError::TooLarge { .. })
        ));
        assert!(sink.is_empty());
    }

    #[test]
    fn debug_shows_the_name_and_the_size_never_the_content() {
        let call = Call {
            command: "post_message".into(),
            args: json!({ "draft": { "body": "the secret plan" } }),
            request_id: Some("r1".into()),
            confirmation: None,
        };
        let text = format!("{call:?}");
        assert!(
            text.contains("post_message") && text.contains("args_bytes"),
            "{text}"
        );
        assert!(!text.contains("secret plan"), "{text}");

        let done = format!(
            "{:?}",
            Reply::Done {
                value: json!("the secret answer")
            }
        );
        let failed = format!(
            "{:?}",
            Reply::Failed {
                kind: "invalid".into(),
                message: "the secret path".into()
            }
        );
        assert!(
            !done.contains("secret") && !failed.contains("secret"),
            "{done} {failed}"
        );

        let event = format!(
            "{:?}",
            Push::Event {
                seq: 1,
                name: "message://appended".into(),
                payload: json!({ "body": "the secret body" }),
            }
        );
        let notice = format!(
            "{:?}",
            Push::Notice {
                seq: 2,
                kind: "approval".into(),
                room_id: Some("secret-id".into()),
                room_name: "secret room".into(),
                member_name: Some("secret agent".into()),
                count: 1,
            }
        );
        assert!(event.contains("message://appended"), "{event}");
        assert!(
            !event.contains("secret") && !notice.contains("secret"),
            "{event} {notice}"
        );
    }

    #[test]
    fn the_hash_of_the_arguments_does_not_depend_on_the_order_of_the_keys() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":[1,2],"x":"é\n"}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"a":{"x":"é\n","y":[1,2]},"b":1}"#).unwrap();
        assert_eq!(canonical_json(&a), r#"{"a":{"x":"é\n","y":[1,2]},"b":1}"#);
        assert_eq!(args_hash(&a), args_hash(&b));
        // A fixed value: the phone and the computer must agree on it.
        // printf '%s' '{"roomId":"r"}' | shasum -a 256
        assert_eq!(
            args_hash(&json!({ "roomId": "r" })),
            "7605dae84096c06c095e204f6937c7dccc68deeaa0a4926c98192ba126546843"
        );
        assert_ne!(
            args_hash(&json!({ "roomId": "r" })),
            args_hash(&json!({ "roomId": "s" }))
        );
    }

    #[test]
    fn a_confirmation_fits_only_its_own_call() {
        let args = json!({ "roomId": "r" });
        let proof = Confirmation::for_call("r1", "delete_room", &args);
        assert!(proof.matches("r1", "delete_room", &args));
        assert!(!proof.matches("r2", "delete_room", &args));
        assert!(!proof.matches("r1", "delete_worktree", &args));
        assert!(!proof.matches("r1", "delete_room", &json!({ "roomId": "s" })));
    }

    #[test]
    fn a_request_id_is_random_and_checked() {
        let a = new_request_id().unwrap();
        let b = new_request_id().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(is_request_id(&a));
        assert!(!is_request_id(""));
        assert!(!is_request_id(&"a".repeat(REQUEST_ID_MAX + 1)));
        assert!(!is_request_id("a b"));
    }

    #[test]
    fn the_version_range_names_the_side_to_update() {
        assert_eq!(protocol_in_use(PROTOCOL), Ok(PROTOCOL));
        assert_eq!(protocol_in_use(OLDEST_PROTOCOL - 1), Err(UpdateSide::Phone));
        assert_eq!(protocol_in_use(PROTOCOL + 1), Err(UpdateSide::Computer));

        let computer = ComputerVersion {
            oldest_protocol: 2,
            protocol: 4,
            app_version: "0.3.0".into(),
        };
        assert_eq!(computer.side_for(1), Some(UpdateSide::Phone));
        assert_eq!(computer.side_for(3), None);
        assert_eq!(computer.side_for(5), Some(UpdateSide::Computer));
        assert_eq!(
            serde_json::to_value(ComputerVersion::of_this_build("0.2.0")).unwrap(),
            json!({ "oldestProtocol": OLDEST_PROTOCOL, "protocol": PROTOCOL, "appVersion": "0.2.0" })
        );

        assert_eq!(app_version_side("0.2.1", "0.2.4"), Ok(None));
        assert_eq!(
            app_version_side("0.2.9", "0.3.0"),
            Ok(Some(UpdateSide::Phone))
        );
        assert_eq!(
            app_version_side("1.0.0", "0.9.0"),
            Ok(Some(UpdateSide::Computer))
        );
        assert_eq!(app_version_side("0.3.0-beta.1", "0.3.2"), Ok(None));
        assert_eq!(app_version_side("0.2", "0.2.0"), Err(VersionError));
        assert_eq!(app_version_side("0.2.0.1", "0.2.0"), Err(VersionError));
        assert_eq!(app_version_side("x.2.0", "0.2.0"), Err(VersionError));
    }
}
