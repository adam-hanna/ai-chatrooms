//! The bridge: the calls of a paired phone, the ledger of its changes, and
//! the start of its event lanes (`docs/design-phone.md`, sections 6.1, 6.4,
//! 6.5, 7.1, 7.4, 16.1 and 17).
//!
//! **A call** (section 6.1) is one bidirectional stream. The bridge reads one
//! `Call` frame and writes exactly one `Reply` frame, then finishes the
//! stream. It never ends a call stream with no `Reply` while the connection
//! lives: a frame that breaks a limit closes the whole connection with
//! `BadFrame` first, and at a quit the service closes each connection
//! (`Stopping` or `RemoteOff`) before it ends the tasks of the bridge
//! (section 7.4). A panic in a body becomes an `internal` answer.
//!
//! The steps of a call, in this order: the phone is still in the list; the
//! surface permits the command (else `invalid` with
//! [`wire::DESKTOP_ONLY`], or [`wire::NEEDS_NEWER_COMPUTER`] for a name
//! with no entry); a risky call carries a [`Confirmation`] for this request
//! ID, this command and the hash of these arguments; a change has a request
//! ID and goes through the ledger; then the body of the command, the same
//! `commands::<name>_with` function as the window calls. The arguments are
//! read by the rule of Tauri (section 6.1, step 5): camelCase keys, only an
//! `Option<T>` may be missing, and an unknown key or a missing required key
//! is `invalid`, never a default.
//!
//! **The arms** come from one macro list: [`with_phone_commands!`] gives the
//! names, and [`spec!`] gives the body and the arguments of each name. A
//! phone command with no entry in `spec!` does not compile, and a
//! desktop-only command has no arm. The test
//! `each_arm_reads_its_arguments_as_the_snapshot_line_says` compares each
//! arm with its `command.<name>.args` line of the snapshot.
//!
//! **The ledger** (section 6.4) keeps for each phone, in memory, each change
//! by its request ID: the hash of the command and the arguments, and
//! "running" or the answer. A change runs in its own task: a lost
//! connection and a revoke do not stop it. An entry stays [`LEDGER_KEEP`]
//! after its end, at most [`LEDGER_ENTRIES`] for each phone (the oldest
//! ended entry goes first), and at most [`LEDGER_BYTES`]. An answer over
//! [`LEDGER_ANSWER_MAX`] is kept as "done, read again". A revoke removes the
//! ledger of the phone.
//!
//! The bridge never writes to the store and never calls the hub or the
//! supervisor itself: each body is a command function of the window, with
//! its checks. It has no provider name.

use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use aichatrooms_remote::surface::{self, Effect};
use aichatrooms_remote::wire::{
    self, CALL_ARGS_MAX, CALL_FRAME_MAX, Call, CloseCode, Confirmation, FrameError, LENGTH_BYTES,
    REPLY_FRAME_MAX, REPLY_VALUE_MAX, Reply,
};
use futures::FutureExt as _;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::phones::{LaneLimits, Outbox, PhoneNoticeFrame, Phones, send_loop};
use super::{Service, close};
use crate::commands::{self, FolderQuery};
use crate::error::{CommandError, ErrorKind};
use crate::events::{FanoutSink, PhoneTarget, TargetId};
use crate::model::{
    AgentDefaults, AgentSettings, ApprovalAnswer, ApprovalId, DecisionDraft, MemberId,
    MessageDraft, NewMember, NewModerator, NewRoom, NotificationSettings, PermissionPreset,
    ProviderId, ProviderSettings, RoomAction, RoomId, RoomPatch, RoomSettings, Seq, SessionId,
    TemplateId, TurnId,
};
use crate::state::{Core, UpdateHold};

const KIB: usize = 1024;

/// The most entries of the ledger of one phone (section 6.4).
pub const LEDGER_ENTRIES: usize = 64;

/// How long the ledger keeps an entry after its end (section 6.4).
pub const LEDGER_KEEP: Duration = Duration::from_secs(10 * 60);

/// The largest answer that the ledger keeps. A larger one is kept as "done,
/// read again" (section 6.4).
pub const LEDGER_ANSWER_MAX: usize = 16 * KIB;

/// The bytes that the ledger counts for an entry beside its answer: the
/// request ID (at most 64), the hash (64) and the rest.
pub const LEDGER_ENTRY_BYTES: usize = 256;

/// The most bytes of the ledger of one phone: about 1 MiB (section 6.4).
/// The count of entries holds it: each entry counts at most
/// [`LEDGER_ENTRY_BYTES`] and [`LEDGER_ANSWER_MAX`].
pub const LEDGER_BYTES: usize = LEDGER_ENTRIES * (LEDGER_ANSWER_MAX + LEDGER_ENTRY_BYTES);

/// How long the phone can send an open change again after it lost its
/// connection (the link of the phone, `client::OPEN_CHANGE_LIFE`). An entry
/// that ended less than this before never goes: the same change could come
/// back and run a second time (section 6.4).
pub const RESEND_WINDOW: Duration = aichatrooms_remote::client::OPEN_CHANGE_LIFE;

/// The most time from the open of a call stream to its whole `Call` frame.
pub const CALL_READ_LIMIT: Duration = wire::READ_WITH_NO_ANSWER;

/// The most time that a removal or an unpair of a phone waits for the change
/// of the settings, which can wait for a panel of the OS (section 8.4). The
/// change goes on in its own task after this time, and the phone gets the
/// notice `removal_pending` (section 6.3). Less than the 10 s that the phone
/// waits for `Unpaired`.
pub const CONTROL_CHANGE_LIMIT: Duration = Duration::from_secs(5);

/// The most time that the end of the tasks of the bridge waits for them
/// after their abort, inside the stop limit of remote access.
pub const BRIDGE_STOP_LIMIT: Duration = Duration::from_millis(200);

/// The most bytes of `Call` frames that the calls of one phone hold at the
/// same time, over each connection of that phone and each change that still
/// runs: two calls of the largest size. A call that does not fit waits for
/// the bytes, at most [`CALL_BUDGET_WAIT`], before its body is read; then it
/// gets `unavailable` with [`CALLS_TOO_LARGE`]. So the calls of one phone
/// cannot make the computer hold gigabytes (the parsed arguments take at
/// most about 16 times their bytes).
pub const CALL_BYTES_BUDGET: usize = 2 * CALL_FRAME_MAX;

/// The most time that a call waits for bytes of [`CALL_BYTES_BUDGET`],
/// inside the 60 s of the read of a call.
pub const CALL_BUDGET_WAIT: Duration = Duration::from_secs(30);

/// The largest `Call` frame, with its length, that is a small call: a Stop,
/// a Deny and each other call of a few fields. Issue #599 (review of PR
/// #600, P3 2): such a call does not wait behind a large call of the same
/// phone. It takes its bytes from [`CALL_BYTES_BUDGET`] when they are free
/// at once, else from [`CALL_RESERVE_BYTES`].
pub const SMALL_CALL_MAX: usize = 16 * 1024;

/// The bytes that only small calls ([`SMALL_CALL_MAX`]) of one phone use
/// when [`CALL_BYTES_BUDGET`] is taken or a large call waits for it. So the
/// calls of one phone hold at most `CALL_BYTES_BUDGET + CALL_RESERVE_BYTES`
/// bytes of call frames. A small call that does not fit in the reserve
/// either waits, as a large call does, at most [`CALL_BUDGET_WAIT`], for
/// the bytes of the main budget or of the reserve, whichever is first.
pub const CALL_RESERVE_BYTES: usize = 4 * SMALL_CALL_MAX;

/// The byte budget of the calls of one phone, shared by each connection of
/// the phone: the main budget and the reserve of the small calls.
#[derive(Clone)]
struct CallBytes {
    main: Arc<Semaphore>,
    reserve: Arc<Semaphore>,
}

impl CallBytes {
    fn new() -> Self {
        Self {
            main: Arc::new(Semaphore::new(CALL_BYTES_BUDGET)),
            reserve: Arc::new(Semaphore::new(CALL_RESERVE_BYTES)),
        }
    }

    /// The bytes of a frame of `cost` bytes, in at most
    /// [`CALL_BUDGET_WAIT`]. A small call asks the main budget first and
    /// the reserve second (`biased`), and takes the first bytes that come.
    /// The main budget serves its calls in order: with a call in its queue,
    /// the ask of the small call waits behind it, so the small call takes
    /// the reserve when the main budget has no bytes for it at once. The
    /// wait that loses ends, and its semaphore gets back each byte that it
    /// gave to it. `None` at the limit.
    async fn take(&self, cost: u32) -> Option<OwnedSemaphorePermit> {
        let small = usize::try_from(cost).is_ok_and(|cost| cost <= SMALL_CALL_MAX);
        if small {
            let main = Arc::clone(&self.main).acquire_many_owned(cost);
            let reserve = Arc::clone(&self.reserve).acquire_many_owned(cost);
            let first = async {
                tokio::select! {
                    biased;
                    permit = main => permit,
                    permit = reserve => permit,
                }
            };
            return tokio::time::timeout(CALL_BUDGET_WAIT, first)
                .await
                .ok()
                .and_then(Result::ok);
        }
        let main = Arc::clone(&self.main).acquire_many_owned(cost);
        tokio::time::timeout(CALL_BUDGET_WAIT, main)
            .await
            .ok()
            .and_then(Result::ok)
    }
}

/// The texts of the refusals of the bridge.
pub const NEEDS_PROOF: &str = "This action needs your confirmation on the phone first.";
pub const NEEDS_REQUEST_ID: &str = "A change from the phone needs a request ID.";
pub const BAD_REQUEST_ID: &str = "The request ID of the call is not valid.";
pub const OTHER_CONTENT: &str = "This request ID belongs to another action.";
pub const USED_REQUEST_ID: &str = "This request ID was used before.";
pub const TOO_MANY_CHANGES: &str = "This phone sent too many actions in the last 5 minutes. \
     The action was not done. Wait a few minutes, then try again.";
pub const READ_AGAIN: &str =
    "The action was done, but its answer is too large to keep. Read the state again.";
pub const NO_CALL: &str = "The phone sent no call on this stream.";
pub const NOT_AN_OBJECT: &str = "The arguments of a call must be a JSON object.";
pub const CORE_GONE: &str = "The app on the computer stops.";
/// The refusal of a call that did not get its bytes in time. The bridge did
/// not read the call, so it does not know if it is a resend of a change that
/// ran: the text is true in both cases.
pub const CALLS_TOO_LARGE: &str = "The computer did not read this request: the phone sent \
     too much data at the same time. If the phone sent this action before, it can be done \
     already. Look before you try again.";

// ---------------------------------------------------------------------------
// The arms

/// The arms of the phone commands: for each name of
/// [`with_phone_commands!`], the body (`commands::<name>_with`), the check
/// of the update hold (`held`: design-updater 7.1) or none (`free`), and
/// each argument as the `#[tauri::command]` function declares it. The order
/// of the arguments is the order of the body.
macro_rules! spec {
    ($cb:ident!($($pre:tt)*) add_member) => { $cb!($($pre)* add_member_with [free] room_id: RoomId, member: NewMember) };
    ($cb:ident!($($pre:tt)*) answer_approval) => { $cb!($($pre)* answer_approval_with [free] approval_id: ApprovalId, answer: ApprovalAnswer) };
    ($cb:ident!($($pre:tt)*) answer_close) => { $cb!($($pre)* answer_close_with [free] room_id: RoomId, accept: bool) };
    ($cb:ident!($($pre:tt)*) app_info) => { $cb!($($pre)* app_info_with [free]) };
    ($cb:ident!($($pre:tt)*) compact_member) => { $cb!($($pre)* compact_member_with [held] member_id: MemberId, keep: Option<String>) };
    ($cb:ident!($($pre:tt)*) continue_message) => { $cb!($($pre)* continue_message_with [free] room_id: RoomId, seq: Seq) };
    ($cb:ident!($($pre:tt)*) create_room) => { $cb!($($pre)* create_room_with [free] spec: NewRoom) };
    ($cb:ident!($($pre:tt)*) decide_message) => { $cb!($($pre)* decide_message_with [free] room_id: RoomId, seq: Seq, decision: DecisionDraft) };
    ($cb:ident!($($pre:tt)*) delete_room) => { $cb!($($pre)* delete_room_with [free] room_id: RoomId) };
    ($cb:ident!($($pre:tt)*) delete_template) => { $cb!($($pre)* delete_template_with [free] id: TemplateId) };
    ($cb:ident!($($pre:tt)*) delete_worktree) => { $cb!($($pre)* delete_worktree_with [free] member_id: MemberId, force: bool) };
    ($cb:ident!($($pre:tt)*) describe_session) => { $cb!($($pre)* describe_session_with [free] provider: ProviderId, session_id: SessionId) };
    ($cb:ident!($($pre:tt)*) edit_member) => { $cb!($($pre)* edit_member_with [held] member_id: MemberId, settings: AgentSettings, expected_preset: PermissionPreset) };
    ($cb:ident!($($pre:tt)*) get_agent) => { $cb!($($pre)* get_agent_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) get_agent_defaults) => { $cb!($($pre)* get_agent_defaults_with [free]) };
    ($cb:ident!($($pre:tt)*) get_data_info) => { $cb!($($pre)* get_data_info_with [free]) };
    ($cb:ident!($($pre:tt)*) get_member_settings) => { $cb!($($pre)* get_member_settings_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) get_notification_settings) => { $cb!($($pre)* get_notification_settings_with [free]) };
    ($cb:ident!($($pre:tt)*) get_provider_settings) => { $cb!($($pre)* get_provider_settings_with [free]) };
    ($cb:ident!($($pre:tt)*) get_repo_trust) => { $cb!($($pre)* get_repo_trust_with [free] path: String) };
    ($cb:ident!($($pre:tt)*) get_room) => { $cb!($($pre)* get_room_with [free] room_id: RoomId) };
    ($cb:ident!($($pre:tt)*) get_room_defaults) => { $cb!($($pre)* get_room_defaults_with [free]) };
    ($cb:ident!($($pre:tt)*) get_template) => { $cb!($($pre)* get_template_with [free] id: TemplateId) };
    ($cb:ident!($($pre:tt)*) inspect_repo) => { $cb!($($pre)* inspect_repo_with [free] path: String) };
    ($cb:ident!($($pre:tt)*) list_approval_rules) => { $cb!($($pre)* list_approval_rules_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) list_approvals) => { $cb!($($pre)* list_approvals_with [free]) };
    ($cb:ident!($($pre:tt)*) list_folders) => { $cb!($($pre)* list_folders_with [free] query: FolderQuery) };
    ($cb:ident!($($pre:tt)*) list_models) => { $cb!($($pre)* list_models_with [free] provider: ProviderId, refresh: bool) };
    ($cb:ident!($($pre:tt)*) list_providers) => { $cb!($($pre)* list_providers_with [free] refresh: bool) };
    ($cb:ident!($($pre:tt)*) list_rooms) => { $cb!($($pre)* list_rooms_with [free]) };
    ($cb:ident!($($pre:tt)*) list_sessions) => { $cb!($($pre)* list_sessions_with [free] room_id: RoomId, provider: ProviderId) };
    ($cb:ident!($($pre:tt)*) list_templates) => { $cb!($($pre)* list_templates_with [free]) };
    ($cb:ident!($($pre:tt)*) mark_room_read) => { $cb!($($pre)* mark_room_read_with [free] room_id: RoomId, seq: Seq) };
    ($cb:ident!($($pre:tt)*) post_message) => { $cb!($($pre)* post_message_with [free] room_id: RoomId, draft: MessageDraft) };
    ($cb:ident!($($pre:tt)*) read_messages) => { $cb!($($pre)* read_messages_with [free] room_id: RoomId, after_seq: Option<Seq>, limit: Option<u32>) };
    ($cb:ident!($($pre:tt)*) read_room_events) => { $cb!($($pre)* read_room_events_with [free] room_id: RoomId, after_id: Option<i64>, before_id: Option<i64>, limit: Option<u32>) };
    ($cb:ident!($($pre:tt)*) read_transcript) => { $cb!($($pre)* read_transcript_with [free] member_id: MemberId, before_turn_id: Option<TurnId>, limit: Option<u32>, result_preview_bytes: Option<u32>) };
    ($cb:ident!($($pre:tt)*) read_turn) => { $cb!($($pre)* read_turn_with [free] member_id: MemberId, turn_id: TurnId, after_idx: Option<u32>, result_preview_bytes: Option<u32>) };
    ($cb:ident!($($pre:tt)*) read_turn_row) => { $cb!($($pre)* read_turn_row_with [free] member_id: MemberId, turn_id: TurnId, idx: u32) };
    ($cb:ident!($($pre:tt)*) remove_member) => { $cb!($($pre)* remove_member_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) restart_member) => { $cb!($($pre)* restart_member_with [held] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) retry_member) => { $cb!($($pre)* retry_member_with [held] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) revoke_approval_rule) => { $cb!($($pre)* revoke_approval_rule_with [free] rule_id: ApprovalId) };
    ($cb:ident!($($pre:tt)*) room_template) => { $cb!($($pre)* room_template_with [free] room_id: RoomId) };
    ($cb:ident!($($pre:tt)*) save_template) => { $cb!($($pre)* save_template_with [free] name: String, spec: NewRoom, replace: bool) };
    ($cb:ident!($($pre:tt)*) send_open_part) => { $cb!($($pre)* send_open_part_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) set_agent_defaults) => { $cb!($($pre)* set_agent_defaults_with [free] defaults: AgentDefaults, expected_preset: PermissionPreset) };
    ($cb:ident!($($pre:tt)*) set_api_key_fallback) => { $cb!($($pre)* set_api_key_fallback_with [free] provider: ProviderId, on: bool) };
    ($cb:ident!($($pre:tt)*) set_moderator) => { $cb!($($pre)* set_moderator_with [held] room_id: RoomId, moderator: NewModerator) };
    ($cb:ident!($($pre:tt)*) set_notification_settings) => { $cb!($($pre)* set_notification_settings_with [free] settings: NotificationSettings) };
    ($cb:ident!($($pre:tt)*) set_provider_settings) => { $cb!($($pre)* set_provider_settings_with [free] settings: ProviderSettings) };
    ($cb:ident!($($pre:tt)*) set_repo_trust) => { $cb!($($pre)* set_repo_trust_with [free] path: String, trusted: bool) };
    ($cb:ident!($($pre:tt)*) set_room_defaults) => { $cb!($($pre)* set_room_defaults_with [free] settings: RoomSettings) };
    ($cb:ident!($($pre:tt)*) set_room_full_auto) => { $cb!($($pre)* set_room_full_auto_with [free] room_id: RoomId, on: bool, expected: bool) };
    ($cb:ident!($($pre:tt)*) set_room_state) => { $cb!($($pre)* set_room_state_with [free] room_id: RoomId, action: RoomAction) };
    ($cb:ident!($($pre:tt)*) start_fresh) => { $cb!($($pre)* start_fresh_with [held] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) stop_turn) => { $cb!($($pre)* stop_turn_with [free] member_id: MemberId) };
    ($cb:ident!($($pre:tt)*) update_room) => { $cb!($($pre)* update_room_with [free] room_id: RoomId, patch: RoomPatch) };
    ($cb:ident!($($pre:tt)*) worktree_status) => { $cb!($($pre)* worktree_status_with [free] member_id: MemberId) };
}

/// The struct of the arguments of one arm: the rule of Tauri.
macro_rules! args_struct {
    ($(#[$meta:meta])* $($key:ident : $ty:ty),*) => {
        $(#[$meta])*
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Args {
            $($key: $ty,)*
        }
    };
}

/// The update hold (`docs/design-updater.md`, section 7.1) before the body
/// of the six commands that start new work with no claim.
macro_rules! hold_check {
    (free, $hold:ident, $name:expr) => {};
    (held, $hold:ident, $name:expr) => {
        commands::refuse_during_update($hold, $name)?;
    };
}

/// Runs one arm.
macro_rules! run_arm {
    ($core:ident, $hold:ident, $args:ident, $name:ident; $with:ident [$held:ident] $($key:ident : $ty:ty),*) => {{
        hold_check!($held, $hold, stringify!($name));
        args_struct!($($key: $ty),*);
        let Args { $($key),* } = parse_args::<Args>(stringify!($name), $args)?;
        answer_value(commands::$with($core, $($key),*).await?)
    }};
}

/// Reads the arguments of one arm with no body (the tests).
#[cfg(test)]
macro_rules! check_arm {
    ($args:ident, $name:ident; $with:ident [$held:ident] $($key:ident : $ty:ty),*) => {{
        args_struct!(#[allow(dead_code, reason = "only the read of the arguments")] $($key: $ty),*);
        parse_args::<Args>(stringify!($name), $args).map(|_| ())
    }};
}

/// The arguments of one arm as the source declares them: key and type.
macro_rules! arg_list {
    ($with:ident [$held:ident] $($key:ident : $ty:ty),*) => {
        vec![$((stringify!($key), stringify!($ty))),*]
    };
}

/// The held commands of one arm.
macro_rules! held_of {
    ($with:ident [$held:ident] $($key:ident : $ty:ty),*) => {
        stringify!($held) == "held"
    };
}

macro_rules! dispatch {
    ($($name:ident),* $(,)?) => {
        /// The body of a phone command. A name with no arm is `internal`:
        /// the surface check comes first and refuses each other name.
        async fn dispatch(
            core: &Core,
            hold: &UpdateHold,
            command: &str,
            args: Value,
        ) -> Result<Value, CommandError> {
            $(
                if command == stringify!($name) {
                    return spec!(run_arm!(core, hold, args, $name;) $name);
                }
            )*
            let _ = (core, hold, args);
            Err(CommandError::new(ErrorKind::Internal, "The bridge has no arm for this command."))
        }

        /// Reads the arguments of a phone command with no body.
        #[cfg(test)]
        fn check_args(command: &str, args: Value) -> Result<(), CommandError> {
            $(
                if command == stringify!($name) {
                    return spec!(check_arm!(args, $name;) $name);
                }
            )*
            let _ = args;
            Err(CommandError::new(ErrorKind::Internal, "no arm"))
        }

        /// Each arm: its name, its arguments, and if the update hold applies.
        pub fn arms() -> Vec<(&'static str, Vec<(&'static str, &'static str)>, bool)> {
            vec![$((stringify!($name), spec!(arg_list!() $name), spec!(held_of!() $name))),*]
        }
    };
}

aichatrooms_remote::with_phone_commands!(dispatch);

/// The arguments of a call, by the rule of Tauri. `null` counts as `{}`.
fn parse_args<T: DeserializeOwned>(command: &str, args: Value) -> Result<T, CommandError> {
    let args = match args {
        Value::Null => Value::Object(serde_json::Map::new()),
        Value::Object(map) => Value::Object(map),
        _ => return Err(CommandError::new(ErrorKind::Invalid, NOT_AN_OBJECT)),
    };
    serde_json::from_value(args).map_err(|error| {
        CommandError::new(
            ErrorKind::Invalid,
            format!("The arguments of {command} are not valid: {error}"),
        )
    })
}

fn answer_value<T: serde::Serialize>(answer: T) -> Result<Value, CommandError> {
    serde_json::to_value(answer).map_err(|error| {
        tracing::warn!(%error, "an answer for a phone did not serialize");
        CommandError::new(ErrorKind::Internal, "The answer did not serialize.")
    })
}

/// The text of an [`ErrorKind`] on the wire, as the window gets it.
fn kind_text(kind: ErrorKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "internal".to_owned())
}

fn failed(kind: ErrorKind, message: impl Into<String>) -> Reply {
    Reply::Failed {
        kind: kind_text(kind),
        message: message.into(),
    }
}

fn invalid(message: impl Into<String>) -> Reply {
    failed(ErrorKind::Invalid, message)
}

/// The bytes of the JSON of a value.
fn json_bytes(value: &impl serde::Serialize) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

// ---------------------------------------------------------------------------
// The ledger

/// What the ledger keeps of an ended change.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    Reply(Arc<Reply>),
    /// The answer was over [`LEDGER_ANSWER_MAX`]: "done, read again".
    ReadAgain,
}

impl Kept {
    /// What the ledger keeps of `reply`.
    pub fn of(reply: &Arc<Reply>) -> Self {
        if json_bytes(&**reply) > LEDGER_ANSWER_MAX {
            Self::ReadAgain
        } else {
            Self::Reply(Arc::clone(reply))
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Reply(reply) => json_bytes(&**reply),
            Self::ReadAgain => READ_AGAIN.len(),
        }
    }

    /// The answer to a resend.
    pub fn reply(&self) -> Reply {
        match self {
            Self::Reply(reply) => (**reply).clone(),
            Self::ReadAgain => failed(ErrorKind::Unavailable, READ_AGAIN),
        }
    }
}

enum State {
    Running(watch::Receiver<Option<Arc<Reply>>>),
    Done { kept: Kept, ended: Instant },
}

struct Entry {
    id: String,
    hash: String,
    state: State,
}

impl Entry {
    fn bytes(&self) -> usize {
        LEDGER_ENTRY_BYTES
            + match &self.state {
                State::Running(_) => 0,
                State::Done { kept, .. } => kept.bytes(),
            }
    }
}

/// What the ledger says about a change.
pub enum Lookup {
    /// A new change: it runs.
    New,
    /// The same change runs: wait for it.
    Running(watch::Receiver<Option<Arc<Reply>>>),
    /// The same change ended: its kept answer.
    Done(Reply),
    /// The same ID with another command or other arguments.
    OtherContent,
    /// The ledger has [`LEDGER_ENTRIES`] entries, and each one runs or
    /// ended less than [`RESEND_WINDOW`] before: the new change is refused.
    Full,
}

/// The ledger of one phone (section 6.4). Pure: the caller gives the time.
#[derive(Default)]
pub struct Ledger {
    entries: VecDeque<Entry>,
}

impl Ledger {
    /// The entries now.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` with no entry.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The bytes that the ledger counts now.
    pub fn bytes(&self) -> usize {
        self.entries.iter().map(Entry::bytes).sum()
    }

    /// Removes each entry that ended more than [`LEDGER_KEEP`] before `now`.
    fn sweep(&mut self, now: Instant) {
        self.entries.retain(|entry| match &entry.state {
            State::Done { ended, .. } => now.saturating_duration_since(*ended) < LEDGER_KEEP,
            State::Running(_) => true,
        });
    }

    /// Looks up `id` with the hash of its content.
    pub fn look(&mut self, id: &str, hash: &str, now: Instant) -> Lookup {
        self.sweep(now);
        match self.entries.iter().find(|entry| entry.id == id) {
            Some(entry) if entry.hash != hash => Lookup::OtherContent,
            Some(Entry {
                state: State::Running(rx),
                ..
            }) => Lookup::Running(rx.clone()),
            Some(Entry {
                state: State::Done { kept, .. },
                ..
            }) => Lookup::Done(kept.reply()),
            None if self.entries.len() >= LEDGER_ENTRIES && self.first_ended(now).is_none() => {
                Lookup::Full
            }
            None => Lookup::New,
        }
    }

    /// Adds a running change. When the ledger is full, the entry that ended
    /// first goes, but only one that ended at least [`RESEND_WINDOW`] before
    /// `now`. The caller looked it up first ([`Lookup::New`]), so such an
    /// entry exists.
    pub fn start(
        &mut self,
        id: &str,
        hash: &str,
        rx: watch::Receiver<Option<Arc<Reply>>>,
        now: Instant,
    ) {
        while self.entries.len() >= LEDGER_ENTRIES {
            match self.first_ended(now) {
                Some(index) => {
                    let _ = self.entries.remove(index);
                }
                None => break,
            }
        }
        self.entries.push_back(Entry {
            id: id.to_owned(),
            hash: hash.to_owned(),
            state: State::Running(rx),
        });
    }

    /// The change `id` ended with `kept`. No entry goes here: the count of
    /// entries holds the bytes under [`LEDGER_BYTES`].
    pub fn finish(&mut self, id: &str, kept: Kept, now: Instant) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.state = State::Done { kept, ended: now };
        }
    }

    /// The place of the entry that ended first among those that ended at
    /// least [`RESEND_WINDOW`] before `now`.
    fn first_ended(&self, now: Instant) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match &entry.state {
                State::Done { ended, .. }
                    if now.saturating_duration_since(*ended) >= RESEND_WINDOW =>
                {
                    Some((index, *ended))
                }
                _ => None,
            })
            .min_by_key(|(_, ended)| *ended)
            .map(|(index, _)| index)
    }
}

/// The hash of the content of a change: the command and the canonical JSON
/// of its arguments.
pub fn content_hash(command: &str, args: &Value) -> String {
    wire::args_hash(&Value::Array(vec![
        Value::String(command.to_owned()),
        args.clone(),
    ]))
}

// ---------------------------------------------------------------------------
// The bridge

/// A step of a body, for the hook of a test.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The bridge read the `Call` frame, before its checks.
    Received,
    /// Before the body of a call runs.
    BeforeBody,
    /// After the body of a call ran, before its `Reply`.
    AfterBody,
}

/// The hook of a test: it runs at each [`Step`] of each call, with the name
/// of the command, and can wait.
#[cfg(any(test, feature = "test-support"))]
pub type Hook = Arc<dyn Fn(Step, &str) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

/// What the bridge needs from the core. `state.rs` makes it from the core;
/// a test makes it from its own core.
#[derive(Clone)]
pub struct BridgeParts {
    core: Weak<Core>,
    hold: UpdateHold,
    fanout: Option<Arc<FanoutSink>>,
    lanes: LaneLimits,
    #[cfg(any(test, feature = "test-support"))]
    hook: Option<Hook>,
}

impl BridgeParts {
    /// The parts of the core: it holds the core only weakly, and the
    /// fan-out point of its events.
    pub fn new(core: &Arc<Core>, hold: UpdateHold) -> Self {
        Self {
            core: Arc::downgrade(core),
            hold,
            fanout: core.fanout().cloned(),
            lanes: LaneLimits::default(),
            #[cfg(any(test, feature = "test-support"))]
            hook: None,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl BridgeParts {
    /// Smaller limits of the lanes, for a test.
    #[must_use]
    pub fn with_lanes(mut self, lanes: LaneLimits) -> Self {
        self.lanes = lanes;
        self
    }

    /// A hook at each step of each call, for a test.
    #[must_use]
    pub fn with_hook(mut self, hook: Hook) -> Self {
        self.hook = Some(hook);
        self
    }
}

/// One connection of a phone, as the bridge sees it. Its lanes and its
/// target of the fan-out point go at [`Bridge::close`], and at the latest
/// when the last reference goes.
pub struct Link {
    key: [u8; 32],
    id: u64,
    outbox: Arc<Outbox>,
    target: Option<TargetId>,
    /// The bytes of `Call` frames that this phone may hold
    /// ([`CALL_BYTES_BUDGET`] and [`CALL_RESERVE_BYTES`]), shared by each
    /// connection of the phone.
    budget: CallBytes,
    bridge: Weak<Bridge>,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Some(bridge) = self.bridge.upgrade() {
            bridge.release(self.id, self.target);
        }
    }
}

impl Link {
    /// The `Interest` of the phone (section 6.3).
    pub fn interest(&self, room: Option<String>, front: bool) {
        self.outbox.set_interest(room, front);
    }

    /// The `Ack` of the phone. An `Ack` of a `seq` that this connection did
    /// not send is ignored.
    pub fn ack(&self, seq: u64) {
        if !self.outbox.ack(seq) {
            tracing::debug!("a phone sent an Ack of no frame of this connection; it is ignored");
        }
    }
}

struct Tasks {
    set: JoinSet<()>,
    stopped: bool,
}

/// The bridge of one service.
pub struct Bridge {
    core: Weak<Core>,
    hold: UpdateHold,
    fanout: Option<Arc<FanoutSink>>,
    phones: Phones,
    ledgers: Mutex<HashMap<[u8; 32], Ledger>>,
    /// The byte budget of the calls of each phone ([`CALL_BYTES_BUDGET`]).
    budgets: Mutex<HashMap<[u8; 32], CallBytes>>,
    tasks: Mutex<Tasks>,
    live: Arc<AtomicUsize>,
    stopped: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    hook: Option<Hook>,
}

/// Counts a live task of the bridge until its future ends or is dropped.
struct Live(Arc<AtomicUsize>);

impl Live {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How a call stream ends.
enum Outcome {
    /// Write this `Reply`, then finish the stream.
    Reply(Reply),
    /// Close the connection with this code: no `Reply` on a closed
    /// connection.
    Close(CloseCode),
    /// The connection ended.
    Gone,
}

impl Bridge {
    pub fn new(parts: BridgeParts) -> Self {
        Self {
            core: parts.core,
            hold: parts.hold,
            fanout: parts.fanout,
            phones: Phones::new(parts.lanes),
            ledgers: Mutex::new(HashMap::new()),
            budgets: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Tasks {
                set: JoinSet::new(),
                stopped: false,
            }),
            live: Arc::new(AtomicUsize::new(0)),
            stopped: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-support"))]
            hook: parts.hook,
        }
    }

    fn ledgers(&self) -> MutexGuard<'_, HashMap<[u8; 32], Ledger>> {
        self.ledgers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn budgets(&self) -> MutexGuard<'_, HashMap<[u8; 32], CallBytes>> {
        self.budgets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lanes of a new connection, before its Welcome (section 6.3).
    pub fn open(self: &Arc<Self>, key: [u8; 32], id: u64) -> Arc<Link> {
        let outbox = self.phones.open(id, key);
        let target = self
            .fanout
            .as_ref()
            .map(|fanout| fanout.add_phone(Arc::clone(&outbox) as Arc<dyn PhoneTarget>));
        Arc::new(Link {
            key,
            id,
            outbox,
            target,
            budget: self
                .budgets()
                .entry(key)
                .or_insert_with(CallBytes::new)
                .clone(),
            bridge: Arc::downgrade(self),
        })
    }

    /// The lanes of a connection go at its end. Safe to call twice.
    pub fn close(&self, link: &Link) {
        self.release(link.id, link.target);
    }

    fn release(&self, id: u64, target: Option<TargetId>) {
        if let (Some(fanout), Some(target)) = (&self.fanout, target) {
            fanout.remove_target(target);
        }
        self.phones.close(id);
    }

    /// Starts the send loop and the calls of a connection after its
    /// Welcome. Each task ends with the connection.
    pub fn serve(
        self: &Arc<Self>,
        link: &Arc<Link>,
        connection: &Connection,
        service: Weak<Service>,
    ) {
        self.spawn(send_loop(connection.clone(), Arc::clone(&link.outbox)));
        let bridge = Arc::clone(self);
        let link = Arc::clone(link);
        let connection = connection.clone();
        self.spawn(async move { bridge.accept_calls(link, connection, service).await });
    }

    /// A revoke: the ledger of the phone goes (section 8.4). A change that
    /// runs goes on, and its answer is not kept.
    pub fn forget(&self, key: &[u8; 32]) {
        self.ledgers().remove(key);
        self.budgets().remove(key);
    }

    /// The bytes of the budget of the calls of `key` that are free now.
    pub fn free_call_bytes(&self, key: &[u8; 32]) -> Option<usize> {
        self.budgets()
            .get(key)
            .map(|budget| budget.main.available_permits())
    }

    /// The free bytes of the reserve of the small calls of the phone `key`
    /// ([`CALL_RESERVE_BYTES`]), when it has a budget.
    pub fn free_reserve_bytes(&self, key: &[u8; 32]) -> Option<usize> {
        self.budgets()
            .get(key)
            .map(|budget| budget.reserve.available_permits())
    }

    /// Gives a notice to each connected phone but `except`.
    pub fn notice(&self, notice: &PhoneNoticeFrame, except: Option<&[u8; 32]>) {
        self.phones.notice(notice, except);
    }

    /// Gives a notice to each connection of one phone.
    pub fn notice_to(&self, notice: &PhoneNoticeFrame, key: &[u8; 32]) {
        self.phones.notice_to(notice, key);
    }

    /// The count of live tasks of the bridge.
    pub fn live_tasks(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }

    /// The bytes of the ledger of the phone `key`.
    pub fn ledger_bytes(&self, key: &[u8; 32]) -> Option<usize> {
        self.ledgers().get(key).map(Ledger::bytes)
    }

    /// The state of the lanes of each connection of the phone `key`.
    pub fn lane_stats(&self, key: &[u8; 32]) -> Vec<super::phones::LaneStats> {
        self.phones.stats(key)
    }

    /// The count of open lanes.
    pub fn open_lanes(&self) -> usize {
        self.phones.len()
    }

    /// Ends each task of the bridge: the calls, the changes and the send
    /// loops. The service closes each connection before (section 7.4).
    /// Safe to call twice.
    pub async fn end_tasks(&self) {
        let _ = self.stopped.swap(true, Ordering::SeqCst);
        let mut set = {
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            tasks.stopped = true;
            std::mem::take(&mut tasks.set)
        };
        set.abort_all();
        let _ = tokio::time::timeout(BRIDGE_STOP_LIMIT, async {
            while set.join_next().await.is_some() {}
        })
        .await;
        self.ledgers().clear();
    }

    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if tasks.stopped {
            return;
        }
        while tasks.set.try_join_next().is_some() {}
        let live = Live::new(&self.live);
        tasks.set.spawn(async move {
            let _live = live;
            work.await;
        });
    }

    async fn accept_calls(
        self: Arc<Self>,
        link: Arc<Link>,
        connection: Connection,
        service: Weak<Service>,
    ) {
        loop {
            let accepted = tokio::select! {
                accepted = connection.accept_bi() => accepted,
                _ = connection.closed() => return,
            };
            let Ok((send, recv)) = accepted else {
                return;
            };
            let bridge = Arc::clone(&self);
            let link = Arc::clone(&link);
            let connection = connection.clone();
            let service = service.clone();
            self.spawn(async move { bridge.call(link, connection, service, send, recv).await });
        }
    }

    /// One call stream: exactly one `Reply`, or a close of the connection
    /// first.
    async fn call(
        self: Arc<Self>,
        link: Arc<Link>,
        connection: Connection,
        service: Weak<Service>,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let work =
            AssertUnwindSafe(self.answer(&link, &connection, &service, &mut recv)).catch_unwind();
        let outcome = tokio::select! {
            outcome = work => outcome.unwrap_or_else(|_| {
                tracing::error!("a call of a phone panicked");
                Outcome::Reply(failed(ErrorKind::Internal, "The call failed on the computer."))
            }),
            _ = connection.closed() => Outcome::Gone,
        };
        match outcome {
            Outcome::Reply(reply) => {
                if wire::write_frame(&mut send, &reply, REPLY_FRAME_MAX)
                    .await
                    .is_err()
                {
                    // The value fits (`run` checks it), so only the
                    // connection fails here.
                    tracing::debug!("a reply did not reach the phone");
                }
                let _ = send.finish();
            }
            Outcome::Close(code) => close(&connection, code, b""),
            Outcome::Gone => {}
        }
    }

    async fn answer(
        self: &Arc<Self>,
        link: &Link,
        connection: &Connection,
        service: &Weak<Service>,
        recv: &mut RecvStream,
    ) -> Outcome {
        let frame = tokio::time::timeout(CALL_READ_LIMIT, read_call(recv, &link.budget)).await;
        let (call, permit) = match frame {
            Ok(Ok(Read::Call(call, permit))) => (call, permit),
            Ok(Ok(Read::OverBudget)) => {
                tracing::info!(
                    "the calls of a phone held their byte budget for too long; the call is refused"
                );
                return Outcome::Reply(failed(ErrorKind::Unavailable, CALLS_TOO_LARGE));
            }
            Ok(Err(error)) if error.close_code().is_some() => {
                tracing::info!(%error, "a phone sent a call that does not read; the connection closes");
                return Outcome::Close(CloseCode::BadFrame);
            }
            Ok(Err(FrameError::Ended | FrameError::Io(_))) | Err(_) => {
                return Outcome::Reply(invalid(NO_CALL));
            }
            Ok(Err(_)) => return Outcome::Close(CloseCode::BadFrame),
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = &self.hook {
            hook(Step::Received, &call.command).await;
        }
        if json_bytes(&call.args) > CALL_ARGS_MAX {
            tracing::info!("a phone sent arguments over their limit; the connection closes");
            return Outcome::Close(CloseCode::BadFrame);
        }
        let Some(service) = service.upgrade() else {
            return Outcome::Gone;
        };
        if !service.listed_key(&link.key) {
            return Outcome::Close(CloseCode::NotPaired);
        }
        let _ = connection;
        Outcome::Reply(self.decide(link, &service, call, permit).await)
    }

    /// The steps 2 to 5 of section 6.1.
    async fn decide(
        self: &Arc<Self>,
        link: &Link,
        service: &Arc<Service>,
        call: Call,
        permit: OwnedSemaphorePermit,
    ) -> Reply {
        let Call {
            command,
            args,
            request_id,
            confirmation,
        } = call;
        let Some(rule) = surface::command(&command) else {
            return invalid(wire::NEEDS_NEWER_COMPUTER);
        };
        if !surface::phone_may_call(&command) {
            return invalid(wire::DESKTOP_ONLY);
        }
        if let Some(id) = &request_id
            && !wire::is_request_id(id)
        {
            return invalid(BAD_REQUEST_ID);
        }
        let proof = surface::needs_proof(&command, &args);
        if proof
            && !confirmed(
                request_id.as_deref(),
                confirmation.as_ref(),
                &command,
                &args,
            )
        {
            tracing::info!(
                command,
                "a phone sent a risky call with no valid confirmation"
            );
            return invalid(NEEDS_PROOF);
        }
        match rule.effect {
            Effect::Read => self.run(&command, args).await,
            Effect::Change => {
                let Some(id) = request_id else {
                    return invalid(NEEDS_REQUEST_ID);
                };
                let change = Change {
                    id,
                    command,
                    args,
                    proof,
                    permit,
                };
                self.change(link, service, change).await
            }
        }
    }

    /// A change through the ledger (section 6.4).
    async fn change(
        self: &Arc<Self>,
        link: &Link,
        service: &Arc<Service>,
        change: Change,
    ) -> Reply {
        let Change {
            id,
            command,
            args,
            proof,
            permit,
        } = change;
        let hash = content_hash(&command, &args);
        let now = Instant::now();
        let mut wait = {
            let mut ledgers = self.ledgers();
            let ledger = ledgers.entry(link.key).or_default();
            match ledger.look(&id, &hash, now) {
                Lookup::OtherContent => return invalid(OTHER_CONTENT),
                Lookup::Full => return failed(ErrorKind::Unavailable, TOO_MANY_CHANGES),
                Lookup::Done(reply) => return reply,
                Lookup::Running(rx) => rx,
                Lookup::New => {
                    // A confirmed ID also goes into the list of the boot, so
                    // that no control frame uses it again (section 7.2).
                    if proof && !service.claim_request_id(&link.key, &id) {
                        return invalid(USED_REQUEST_ID);
                    }
                    let (tx, rx) = watch::channel(None);
                    ledger.start(&id, &hash, rx.clone(), now);
                    drop(ledgers);
                    self.start_change(link.key, id, command, args, tx, permit);
                    rx
                }
            }
        };
        match wait.wait_for(Option::is_some).await {
            Ok(reply) => reply.as_ref().map_or_else(
                || failed(ErrorKind::Internal, CORE_GONE),
                |reply| (**reply).clone(),
            ),
            Err(_) => failed(ErrorKind::Unavailable, CORE_GONE),
        }
    }

    /// Runs a change in its own task: a lost connection and a revoke do not
    /// stop it. Its answer goes into the ledger, then to each waiter.
    fn start_change(
        self: &Arc<Self>,
        key: [u8; 32],
        id: String,
        command: String,
        args: Value,
        tx: watch::Sender<Option<Arc<Reply>>>,
        permit: OwnedSemaphorePermit,
    ) {
        let bridge = Arc::clone(self);
        self.spawn(async move {
            // The bytes of the call count until its arguments are gone.
            let _permit = permit;
            let reply = AssertUnwindSafe(bridge.run(&command, args))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    tracing::error!(command, "a change of a phone panicked");
                    failed(ErrorKind::Internal, "The action failed on the computer.")
                });
            let ok = matches!(reply, Reply::Done { .. });
            let reply = Arc::new(reply);
            if let Some(ledger) = bridge.ledgers().get_mut(&key) {
                ledger.finish(&id, Kept::of(&reply), Instant::now());
            }
            tracing::info!(
                phone = %aichatrooms_remote::pairing::short_key(&key),
                command,
                ok,
                "a phone ran a change"
            );
            let _ = tx.send(Some(reply));
        });
    }

    /// The body of a call (step 5 of section 6.1): the answer or the error
    /// of the command, unchanged. An answer over [`REPLY_VALUE_MAX`] is
    /// `invalid` with [`wire::ANSWER_TOO_LARGE`].
    async fn run(&self, command: &str, args: Value) -> Reply {
        let Some(core) = self.core.upgrade() else {
            return failed(ErrorKind::Unavailable, CORE_GONE);
        };
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = &self.hook {
            hook(Step::BeforeBody, command).await;
        }
        let result = dispatch(&core, &self.hold, command, args).await;
        drop(core);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = &self.hook {
            hook(Step::AfterBody, command).await;
        }
        match result {
            Ok(value) if json_bytes(&value) > REPLY_VALUE_MAX => invalid(wire::ANSWER_TOO_LARGE),
            Ok(value) => Reply::Done { value },
            Err(error) => failed(error.kind, error.message),
        }
    }
}

/// A change that passed the checks of [`Bridge::decide`].
struct Change {
    id: String,
    command: String,
    args: Value,
    /// The call needed a proof, and it was valid.
    proof: bool,
    /// The bytes of its `Call` frame ([`CALL_BYTES_BUDGET`]).
    permit: OwnedSemaphorePermit,
}

/// What [`read_call`] read.
enum Read {
    /// A `Call`, with the bytes of its frame from the budget of the
    /// connection.
    Call(Call, OwnedSemaphorePermit),
    /// The bytes of the frame did not come free in [`CALL_BUDGET_WAIT`].
    /// Nothing more of the stream was read.
    OverBudget,
}

/// Reads one `Call` frame, as [`wire::read_frame`] does, but takes the
/// bytes of the frame from `budget` after the length and before the body.
async fn read_call<R: AsyncRead + Unpin>(
    reader: &mut R,
    budget: &CallBytes,
) -> Result<Read, FrameError> {
    let io = |error: std::io::Error| FrameError::Io(error.kind());
    let mut header = [0u8; LENGTH_BYTES];
    let mut got = 0;
    while got < LENGTH_BYTES {
        let Some(slot) = header.get_mut(got..) else {
            break;
        };
        match reader.read(slot).await.map_err(io)? {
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
    let len = usize::try_from(u32::from_be_bytes(header)).unwrap_or(usize::MAX);
    if len > CALL_FRAME_MAX {
        return Err(FrameError::TooLarge {
            len,
            max: CALL_FRAME_MAX,
        });
    }
    let cost = u32::try_from(len + LENGTH_BYTES).unwrap_or(u32::MAX);
    let Some(permit) = budget.take(cost).await else {
        return Ok(Read::OverBudget);
    };
    // The frame with its length, for `wire::decode`. It grows only as the
    // bytes arrive, as in `wire::read_frame`.
    let whole = LENGTH_BYTES + len;
    let mut frame = header.to_vec();
    while frame.len() < whole {
        let start = frame.len();
        let step = (whole - start).min(64 * 1024);
        frame.resize(start + step, 0);
        let read = match frame.get_mut(start..) {
            Some(slot) => reader.read(slot).await.map_err(io)?,
            None => 0,
        };
        if read == 0 {
            return Err(FrameError::Cut {
                got: start - LENGTH_BYTES,
                wanted: len,
            });
        }
        frame.truncate(start + read);
    }
    let call = wire::decode::<Call>(&frame, CALL_FRAME_MAX)?;
    Ok(Read::Call(call, permit))
}

/// `true` when `confirmation` names this request ID, this command and the
/// hash of these arguments (section 16.1).
fn confirmed(
    request_id: Option<&str>,
    confirmation: Option<&Confirmation>,
    command: &str,
    args: &Value,
) -> bool {
    match (request_id, confirmation) {
        (Some(id), Some(confirmation)) => confirmation.matches(id, command, args),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use aichatrooms_remote::surface::{COMMANDS, PHONE_COMMANDS};
    use serde_json::json;

    use super::*;

    /// The `command.<name>.args` lines of the snapshot: key, optional.
    fn snapshot_args() -> BTreeMap<String, Vec<(String, bool, String)>> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("remote")
            .join("surface.snapshot.txt");
        let text = std::fs::read_to_string(path).unwrap();
        let mut out = BTreeMap::new();
        for line in text.lines() {
            let Some(rest) = line.strip_prefix("command.") else {
                continue;
            };
            let Some((key, value)) = rest.split_once(' ') else {
                continue;
            };
            let Some(name) = key.strip_suffix(".args") else {
                continue;
            };
            let args = if value == "-" {
                Vec::new()
            } else {
                value
                    .split(' ')
                    .map(|arg| {
                        let (key, ty) = arg.split_once(':').unwrap();
                        match key.strip_suffix('?') {
                            Some(key) => (key.to_owned(), true, ty.to_owned()),
                            None => (key.to_owned(), false, ty.to_owned()),
                        }
                    })
                    .collect()
            };
            out.insert(name.to_owned(), args);
        }
        out
    }

    fn camel(snake: &str) -> String {
        let mut out = String::new();
        let mut upper = false;
        for c in snake.chars() {
            if c == '_' {
                upper = true;
            } else if upper {
                out.extend(c.to_uppercase());
                upper = false;
            } else {
                out.push(c);
            }
        }
        out
    }

    /// An arm as the snapshot writes it.
    fn arm_line(args: &[(&str, &str)]) -> Vec<(String, bool, String)> {
        let mut out: Vec<(String, bool, String)> = args
            .iter()
            .map(|(key, ty)| {
                let ty: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
                match ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')) {
                    Some(inner) => (camel(key), true, inner.to_owned()),
                    None => (camel(key), false, ty),
                }
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn each_phone_command_has_an_arm_and_no_other_command_has_one() {
        let arms: Vec<&str> = arms().into_iter().map(|(name, _, _)| name).collect();
        assert_eq!(arms, PHONE_COMMANDS);
        let phone: Vec<&str> = COMMANDS
            .iter()
            .filter(|rule| rule.phone())
            .map(|rule| rule.name)
            .collect();
        let mut sorted = arms.clone();
        sorted.sort_unstable();
        let mut phone_sorted = phone.clone();
        phone_sorted.sort_unstable();
        assert_eq!(sorted, phone_sorted);
        for rule in COMMANDS.iter().filter(|rule| !rule.phone()) {
            assert!(!arms.contains(&rule.name), "{} has an arm", rule.name);
        }
    }

    #[test]
    fn each_arm_reads_its_arguments_as_the_snapshot_line_says() {
        let lines = snapshot_args();
        for (name, args, _) in arms() {
            let mut line = lines
                .get(name)
                .unwrap_or_else(|| panic!("no args line for {name}"))
                .clone();
            line.sort();
            assert_eq!(arm_line(&args), line, "the arguments of {name}");
        }
    }

    /// The real reader of each arm: a missing required key and an unknown
    /// key are `invalid`, a missing optional key is not, and the keys that
    /// serde expects are the keys of the snapshot line.
    #[test]
    fn each_arm_refuses_a_missing_required_key_and_an_unknown_key() {
        let lines = snapshot_args();
        for name in PHONE_COMMANDS {
            let line = &lines[*name];
            let required: BTreeSet<&str> = line
                .iter()
                .filter(|(_, optional, _)| !optional)
                .map(|(key, _, _)| key.as_str())
                .collect();
            let empty = check_args(name, json!({}));
            if required.is_empty() {
                assert!(empty.is_ok(), "{name}: {empty:?}");
                assert!(check_args(name, Value::Null).is_ok(), "{name}");
            } else {
                let error = empty.unwrap_err();
                assert_eq!(error.kind, ErrorKind::Invalid, "{name}");
                let missing = error
                    .message
                    .split("missing field `")
                    .nth(1)
                    .and_then(|rest| rest.split('`').next())
                    .unwrap_or_else(|| panic!("{name}: {}", error.message));
                assert!(required.contains(missing), "{name}: {missing}");
            }
            let error = check_args(name, json!({ "zzUnknown": 1 })).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid, "{name}");
            let expected: BTreeSet<String> = match error.message.split("expected one of ").nth(1) {
                Some(list) => list
                    .split(", ")
                    .map(|key| key.trim_matches(|c| c == '`' || c == ' ').to_owned())
                    .collect(),
                // One field: "expected `a`"; two: "expected `a` or `b`".
                None if error.message.contains("expected `") => error
                    .message
                    .split("expected ")
                    .nth(1)
                    .unwrap_or_default()
                    .split(" or ")
                    .map(|key| key.trim_matches(|c| c == '`' || c == ' ').to_owned())
                    .collect(),
                None => {
                    assert!(
                        error.message.contains("there are no fields"),
                        "{name}: {}",
                        error.message
                    );
                    BTreeSet::new()
                }
            };
            let keys: BTreeSet<String> = line.iter().map(|(key, _, _)| key.clone()).collect();
            assert_eq!(expected, keys, "{name}");
            let error = check_args(name, json!([1, 2])).unwrap_err();
            assert_eq!(error.message, NOT_AN_OBJECT);
        }
    }

    #[test]
    fn a_call_with_no_optional_key_reads_and_one_with_null_reads_too() {
        assert!(check_args("read_messages", json!({ "roomId": "r" })).is_ok());
        assert!(
            check_args(
                "read_messages",
                json!({ "roomId": "r", "afterSeq": null, "limit": null })
            )
            .is_ok()
        );
        // The snake case key of the Rust name is not the key of the wire.
        assert!(check_args("read_messages", json!({ "room_id": "r" })).is_err());
        // `expectedPreset` is required (design-phone 11.2).
        let error = check_args("set_agent_defaults", json!({ "defaults": {} })).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid);
    }

    #[test]
    fn the_update_hold_applies_to_the_six_commands_of_the_updater() {
        let held: BTreeSet<&str> = arms()
            .into_iter()
            .filter(|(_, _, held)| *held)
            .map(|(name, _, _)| name)
            .collect();
        assert_eq!(
            held,
            BTreeSet::from([
                "compact_member",
                "edit_member",
                "restart_member",
                "retry_member",
                "set_moderator",
                "start_fresh",
            ])
        );
    }

    #[test]
    fn the_limits_of_the_bridge_are_named() {
        assert_eq!(LEDGER_ENTRIES, 64);
        assert_eq!(LEDGER_KEEP, Duration::from_secs(600));
        assert_eq!(LEDGER_ANSWER_MAX, 16 * 1024);
        assert_eq!(RESEND_WINDOW, aichatrooms_remote::client::OPEN_CHANGE_LIFE);
        assert!(RESEND_WINDOW < LEDGER_KEEP);
        const { assert!(LEDGER_BYTES <= 1024 * 1024 + 64 * 1024, "about 1 MiB") };
        assert_eq!(CALL_READ_LIMIT, Duration::from_secs(60));
        assert!(CONTROL_CHANGE_LIMIT < wire::HELLO_TO_WELCOME);
        assert!(BRIDGE_STOP_LIMIT < super::super::STOP_LIMIT);
    }

    /// A `Done` reply whose JSON has exactly `bytes` bytes.
    fn reply_of(bytes: usize) -> Arc<Reply> {
        let overhead = json_bytes(&Reply::Done { value: json!("") });
        Arc::new(Reply::Done {
            value: json!("x".repeat(bytes - overhead)),
        })
    }

    fn rx() -> watch::Receiver<Option<Arc<Reply>>> {
        watch::channel(None).1
    }

    #[test]
    fn an_answer_at_the_limit_is_kept_and_one_byte_over_is_read_again() {
        let at = reply_of(LEDGER_ANSWER_MAX);
        assert_eq!(json_bytes(&*at), LEDGER_ANSWER_MAX);
        assert_eq!(Kept::of(&at), Kept::Reply(Arc::clone(&at)));
        let over = reply_of(LEDGER_ANSWER_MAX + 1);
        assert_eq!(Kept::of(&over), Kept::ReadAgain);
        assert_eq!(
            Kept::ReadAgain.reply(),
            failed(ErrorKind::Unavailable, READ_AGAIN)
        );
    }

    #[test]
    fn the_ledger_gives_the_kept_answer_and_refuses_other_content() {
        let now = Instant::now();
        let mut ledger = Ledger::default();
        let hash = content_hash("post_message", &json!({ "a": 1 }));
        assert!(matches!(ledger.look("id1", &hash, now), Lookup::New));
        ledger.start("id1", &hash, rx(), now);
        assert!(matches!(ledger.look("id1", &hash, now), Lookup::Running(_)));
        let other = content_hash("post_message", &json!({ "a": 2 }));
        assert!(matches!(
            ledger.look("id1", &other, now),
            Lookup::OtherContent
        ));
        let other_command = content_hash("delete_room", &json!({ "a": 1 }));
        assert!(matches!(
            ledger.look("id1", &other_command, now),
            Lookup::OtherContent
        ));
        let reply = Arc::new(Reply::Done { value: json!(7) });
        ledger.finish("id1", Kept::of(&reply), now);
        assert!(matches!(ledger.look("id1", &hash, now), Lookup::Done(r) if r == *reply));
        // After 10 minutes the entry is gone.
        let later = now + LEDGER_KEEP;
        assert!(matches!(ledger.look("id1", &hash, later), Lookup::New));
        assert!(ledger.is_empty());
    }

    /// Fills a ledger with 64 running entries `id0` to `id63`.
    fn full(now: Instant) -> Ledger {
        let mut ledger = Ledger::default();
        for n in 0..LEDGER_ENTRIES {
            let id = format!("id{n}");
            assert!(matches!(ledger.look(&id, "h", now), Lookup::New));
            ledger.start(&id, "h", rx(), now);
        }
        ledger
    }

    #[test]
    fn a_full_ledger_drops_only_an_entry_past_the_resend_window_the_first_ended_first() {
        let now = Instant::now();
        let mut ledger = full(now);
        // Each entry runs: the new change is refused.
        assert!(matches!(ledger.look("new", "h", now), Lookup::Full));
        // `id5` ends first, `id3` one second later: the end order, not the
        // start order, decides.
        ledger.finish("id5", Kept::of(&reply_of(100)), now);
        let one = Duration::from_secs(1);
        ledger.finish("id3", Kept::of(&reply_of(100)), now + one);
        // Inside the resend window nothing goes: the phone can still send
        // `id5` or `id3` again.
        let inside = now + RESEND_WINDOW - one;
        assert!(matches!(ledger.look("new", "h", inside), Lookup::Full));
        // At the end of the window of `id5` only: `id5` goes, `id3` stays.
        let at = now + RESEND_WINDOW;
        assert!(matches!(ledger.look("new", "h", at), Lookup::New));
        ledger.start("new", "h", rx(), at);
        assert_eq!(ledger.len(), LEDGER_ENTRIES);
        assert!(matches!(ledger.look("id3", "h", at), Lookup::Done(_)));
        let has = |ledger: &Ledger, id: &str| ledger.entries.iter().any(|entry| entry.id == id);
        assert!(!has(&ledger, "id5"));
        // Now `id3` is past its window too, and it goes next.
        let later = now + RESEND_WINDOW + one;
        assert!(matches!(ledger.look("next", "h", later), Lookup::New));
        ledger.start("next", "h", rx(), later);
        assert!(!has(&ledger, "id3"));
        assert!(has(&ledger, "new"));
        assert_eq!(ledger.len(), LEDGER_ENTRIES);
        // Both past the window: the one that ended first goes, not the one
        // that started first.
        let mut both = full(now);
        both.finish("id5", Kept::of(&reply_of(100)), now);
        both.finish("id3", Kept::of(&reply_of(100)), now + one);
        let past = now + RESEND_WINDOW + one;
        assert!(matches!(both.look("new", "h", past), Lookup::New));
        both.start("new", "h", rx(), past);
        assert!(!has(&both, "id5"));
        assert!(has(&both, "id3"));
    }

    /// Round 2 review of PR #600 (R2-P2-1): the pair of rules. The phone
    /// sends a change again only within `OPEN_CHANGE_LIFE` from its first
    /// send; the computer receives it after that send and keeps its entry
    /// for `RESEND_WINDOW` from its end. So each resend finds the entry, also
    /// with a full ledger of newer changes and after each sweep.
    #[test]
    fn each_resend_in_the_life_of_a_change_finds_its_entry() {
        assert!(RESEND_WINDOW >= aichatrooms_remote::client::OPEN_CHANGE_LIFE);
        assert!(LEDGER_KEEP >= RESEND_WINDOW);
        let life = aichatrooms_remote::client::OPEN_CHANGE_LIFE;
        let sent = Instant::now();
        let second = Duration::from_secs(1);
        // The computer gets the change 0 to 4 minutes after the first send
        // (a slow link), and the body takes 0 s to 3 minutes.
        for received in [0, 1, 60, 240] {
            for runs in [0, 1, 180] {
                let start = sent + second * received;
                let end = start + second * runs;
                let mut ledger = Ledger::default();
                assert!(matches!(ledger.look("a", "h", start), Lookup::New));
                ledger.start("a", "h", rx(), start);
                ledger.finish("a", Kept::of(&reply_of(100)), end);
                // 63 newer changes fill the ledger and end at once.
                for n in 0..(LEDGER_ENTRIES - 1) {
                    let id = format!("n{n}");
                    assert!(matches!(ledger.look(&id, "h", end), Lookup::New));
                    ledger.start(&id, "h", rx(), end);
                    ledger.finish(&id, Kept::of(&reply_of(100)), end);
                }
                // Each moment in the life of the phone: a newer change comes
                // first, then the resend of `a`.
                let mut at = end;
                let mut newer = 0;
                while at < sent + life {
                    newer += 1;
                    let id = format!("newer{newer}");
                    if matches!(ledger.look(&id, "h", at), Lookup::New) {
                        ledger.start(&id, "h", rx(), at);
                        ledger.finish(&id, Kept::of(&reply_of(100)), at);
                    }
                    assert!(
                        matches!(ledger.look("a", "h", at), Lookup::Done(_)),
                        "received {received} s, runs {runs} s, at {:?}",
                        at - sent
                    );
                    at += second * 7;
                }
            }
        }
    }

    /// Round 2 review of PR #600 (R2-P3-5): a `Link` that goes with no
    /// `Bridge::close` (a session future that a stop drops) still removes
    /// its lanes and its target of the fan-out point.
    #[test]
    fn a_link_that_drops_with_no_close_leaves_no_lane_and_no_target() {
        let window = Arc::new(crate::events::RecordingSink::new());
        let fanout = Arc::new(FanoutSink::new(window));
        let parts = BridgeParts {
            core: Weak::new(),
            hold: UpdateHold::default(),
            fanout: Some(Arc::clone(&fanout)),
            lanes: LaneLimits::default(),
            hook: None,
        };
        let bridge = Arc::new(Bridge::new(parts));
        let link = bridge.open([7; 32], 1);
        assert_eq!(bridge.open_lanes(), 1);
        assert_eq!(fanout.target_count(), 1);
        drop(link);
        assert_eq!(bridge.open_lanes(), 0);
        assert_eq!(fanout.target_count(), 0);
        // A close, then the drop: nothing twice.
        let link = bridge.open([7; 32], 2);
        bridge.close(&link);
        drop(link);
        assert_eq!(bridge.open_lanes(), 0);
        assert_eq!(fanout.target_count(), 0);
    }

    #[test]
    fn the_ledger_stays_inside_its_byte_limit() {
        let start = Instant::now();
        let mut ledger = Ledger::default();
        // A change each 6 s: after 50 changes the first passes its window.
        let step = Duration::from_secs(6);
        let mut now = start;
        for n in 0..(LEDGER_ENTRIES * 3) {
            let id = format!("id{n}");
            match ledger.look(&id, &"h".repeat(64), now) {
                Lookup::New => {
                    ledger.start(&id, &"h".repeat(64), rx(), now);
                    ledger.finish(&id, Kept::of(&reply_of(LEDGER_ANSWER_MAX)), now);
                }
                Lookup::Full => {}
                _ => panic!("a new ID"),
            }
            assert!(ledger.bytes() <= LEDGER_BYTES, "{}", ledger.bytes());
            assert!(ledger.len() <= LEDGER_ENTRIES);
            now += step;
        }
        // At the limit: 64 entries with the largest kept answer fit.
        let mut at = full(start);
        for n in 0..LEDGER_ENTRIES {
            at.finish(
                &format!("id{n}"),
                Kept::of(&reply_of(LEDGER_ANSWER_MAX)),
                start,
            );
        }
        assert_eq!(at.bytes(), LEDGER_BYTES);
        // One byte over the kept limit: the answer is "read again".
        let mut small = Ledger::default();
        small.start("a", "h", rx(), start);
        small.finish("a", Kept::of(&reply_of(LEDGER_ANSWER_MAX + 1)), start);
        assert_eq!(small.bytes(), LEDGER_ENTRY_BYTES + READ_AGAIN.len());
    }

    #[test]
    fn the_content_hash_does_not_depend_on_the_order_of_the_keys() {
        let a = content_hash("c", &json!({ "x": 1, "y": 2 }));
        let b = content_hash(
            "c",
            &serde_json::from_str::<Value>(r#"{"y":2,"x":1}"#).unwrap(),
        );
        assert_eq!(a, b);
        assert_ne!(a, content_hash("d", &json!({ "x": 1, "y": 2 })));
    }

    #[test]
    fn a_confirmation_must_name_this_id_this_command_and_these_arguments() {
        let args = json!({ "roomId": "r" });
        let good = Confirmation::for_call("id1", "delete_room", &args);
        assert!(confirmed(Some("id1"), Some(&good), "delete_room", &args));
        assert!(!confirmed(Some("id2"), Some(&good), "delete_room", &args));
        assert!(!confirmed(
            Some("id1"),
            Some(&good),
            "delete_template",
            &args
        ));
        assert!(!confirmed(
            Some("id1"),
            Some(&good),
            "delete_room",
            &json!({ "roomId": "other" })
        ));
        assert!(!confirmed(None, Some(&good), "delete_room", &args));
        assert!(!confirmed(Some("id1"), None, "delete_room", &args));
    }
}
