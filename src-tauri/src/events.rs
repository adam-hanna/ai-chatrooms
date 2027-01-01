//! Tauri events: the messages that the core sends to the UI (PRD 5, "Components";
//! `docs/design.md`, section 8.2).
//!
//! The UI listens with the typed wrappers in `src/core/events.ts`. Keep each event
//! name here equal to its name there. A frontend test reads each
//! `pub const NAME: &str = "..."` of this file as an event name, so this file
//! holds no other string constant.
//!
//! An event that the core sends before the UI listens is lost. Thus each event
//! must have a command that returns the same state. The UI listens first and then
//! calls the command.
//!
//! The core sends each event except `core://ready` and `update://changed`
//! through [`EventSink`]. `update://changed` must also go out while the core
//! stops (`docs/design-updater.md`, section 4.2), so it uses
//! `AppHandle::emit` ([`emit_update_changed`]). The
//! hub, the supervisor and `cli_env` hold an `Arc<dyn EventSink>`. The app gives
//! them a [`TauriSink`] behind a [`FanoutSink`] (`docs/design-phone.md`,
//! section 6.2). Tests give them a [`RecordingSink`].

use std::collections::VecDeque;
use std::fmt;
use std::marker::PhantomData;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime};

use aichatrooms_remote::surface::phone_may_get;
use aichatrooms_remote::view::RemoteAccessView;

use crate::commands::AppInfo;
use crate::error::Result;
use crate::model::{
    ActivityEvent, ApprovalView, MemberView, MessageView, ProviderStatus, RoomDeleted,
    RoomEventView, RoomSummary, UpdateStatus,
};

// The event names. One on each line, in alphabetical order of the name.
/// M3: a permission request opens, is answered or closes
/// (`docs/design-m3.md`, section 13.2). The payload is [`ApprovalView`]. The
/// command `list_approvals` returns the same state.
pub const APPROVAL_CHANGED: &str = "approval://changed";
/// Sent once, when the startup of the core is complete. The payload is [`AppInfo`].
pub const CORE_READY: &str = "core://ready";
/// The core lost one or more state events: the UI did not take them fast
/// enough, or Tauri could not send them. The UI must read each snapshot
/// again. The payload is [`CoreResync`].
pub const CORE_RESYNC: &str = "core://resync";
/// Phone issue 0.2 (`docs/design-phone.md`, section 11.1): a command wrote a
/// part of the data that has no event of its own, for example the defaults
/// for new agents. The payload is [`DataChanged`]. It holds no value: a
/// screen that shows the part reads it again with its command.
pub const DATA_CHANGED: &str = "data://changed";
/// A driver event of a turn. The payload is [`ActivityEvent`]. It is the only
/// event with no command that returns the same state: it is a live view. A
/// lost activity event loses only live text. `get_room` gives the state of
/// each member (`docs/design.md`, section 8.2).
pub const MEMBER_ACTIVITY: &str = "member://activity";
/// The status or the pending count of a member changed. The payload is the
/// full [`MemberView`].
pub const MEMBER_CHANGED: &str = "member://changed";
/// A message is committed, and again when one of its deliveries fails. The
/// payload is [`MessageView`].
pub const MESSAGE_APPENDED: &str = "message://appended";
/// A refresh of the providers ended. The payload is a list of [`ProviderStatus`].
pub const PROVIDERS_CHANGED: &str = "providers://changed";
/// Phone issue 0.2 (`docs/design-phone.md`, section 5.3): the state of remote
/// access changed. The payload is the full [`RemoteAccessView`]. The command
/// `get_remote_access` returns the same state. Desktop only: it holds the
/// live pairing code, so [`FanoutSink`] gives it to no phone.
pub const REMOTE_CHANGED: &str = "remote://changed";
/// A room is made, or its state, settings, brief, quiet flag, needs-routing
/// count, read `seq` or close proposal changed. The payload is
/// [`RoomSummary`].
pub const ROOM_CHANGED: &str = "room://changed";
/// M4: a closed room and each of its rows are deleted (`docs/design-m4.md`,
/// sections 3.4 and 8.3). The payload is [`RoomDeleted`]. The command
/// `list_rooms` returns the same state: the room is not in it.
pub const ROOM_DELETED: &str = "room://deleted";
/// A room event is committed (`docs/design-m2.md`, section 11.2). The
/// payload is [`RoomEventView`]. The command `read_room_events` returns the
/// same state.
pub const ROOM_EVENT: &str = "room://event";
/// The updater: its state changed (`docs/design-updater.md`, section 4.2).
/// The payload is the full [`UpdateStatus`]. The command
/// `get_update_status` returns the same state. It goes out with
/// [`emit_update_changed`], not through [`EventSink`]. Desktop only: no
/// phone gets it.
pub const UPDATE_CHANGED: &str = "update://changed";

/// Sends the [`CORE_READY`] event to all windows.
///
/// # Errors
///
/// Returns an error when Tauri cannot send the event.
pub fn emit_core_ready<R: Runtime>(app: &AppHandle<R>, info: &AppInfo) -> Result<()> {
    app.emit(CORE_READY, info)?;
    Ok(())
}

/// Sends the [`UPDATE_CHANGED`] event to all windows. It needs no core, so
/// it also works while the core stops.
///
/// # Errors
///
/// Returns an error when Tauri cannot send the event.
pub fn emit_update_changed<R: Runtime>(app: &AppHandle<R>, status: &UpdateStatus) -> Result<()> {
    app.emit(UPDATE_CHANGED, status)?;
    Ok(())
}

/// The payload of [`CORE_RESYNC`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct CoreResync {
    /// The count of state events that the core did not send since the last
    /// `core://resync`.
    pub lost: u32,
}

/// The part of the data that a [`DATA_CHANGED`] event names
/// (`docs/design-phone.md`, section 11.1). Each part has its read command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum DataPart {
    /// `get_agent_defaults`. `set_agent_defaults` changes it.
    AgentDefaults,
    /// `get_room_defaults`. `set_room_defaults` changes it.
    RoomDefaults,
    /// `get_notification_settings`. `set_notification_settings` changes it.
    Notifications,
    /// `get_provider_settings`. `set_provider_settings` and
    /// `set_api_key_fallback` change it.
    Providers,
    /// `get_repo_trust`. `set_repo_trust` changes it.
    RepoTrust,
    /// `list_approval_rules`. "Always allow" in `answer_approval` and
    /// `revoke_approval_rule` change it.
    ApprovalRules,
    /// `list_templates`. `save_template` and `delete_template` change it.
    Templates,
    /// `worktree_status`. `delete_worktree` changes it.
    Worktrees,
}

/// The payload of [`DATA_CHANGED`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub struct DataChanged {
    pub part: DataPart,
}

/// An event of the core for the UI, except `core://ready` and
/// `core://resync`. Only the sink makes `core://resync`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    RoomChanged(RoomSummary),
    MemberChanged(MemberView),
    MessageAppended(MessageView),
    Activity(ActivityEvent),
    ProvidersChanged(Vec<ProviderStatus>),
    RoomEvent(RoomEventView),
    /// M3 (`docs/design-m3.md`, section 13.2).
    ApprovalChanged(ApprovalView),
    /// M4 (`docs/design-m4.md`, section 3.4).
    RoomDeleted(RoomDeleted),
    /// Phone issue 0.2 (`docs/design-phone.md`, section 11.1).
    DataChanged(DataChanged),
    /// Phone issue 0.2 (`docs/design-phone.md`, section 5.3). Desktop only.
    RemoteChanged(Box<RemoteAccessView>),
}

impl UiEvent {
    /// The Tauri event name of this event.
    pub fn name(&self) -> &'static str {
        match self {
            Self::RoomChanged(_) => ROOM_CHANGED,
            Self::MemberChanged(_) => MEMBER_CHANGED,
            Self::MessageAppended(_) => MESSAGE_APPENDED,
            Self::Activity(_) => MEMBER_ACTIVITY,
            Self::ProvidersChanged(_) => PROVIDERS_CHANGED,
            Self::RoomEvent(_) => ROOM_EVENT,
            Self::ApprovalChanged(_) => APPROVAL_CHANGED,
            Self::RoomDeleted(_) => ROOM_DELETED,
            Self::DataChanged(_) => DATA_CHANGED,
            Self::RemoteChanged(_) => REMOTE_CHANGED,
        }
    }

    /// A state event has a command that returns the same state. Only
    /// `member://activity` is not a state event.
    pub fn is_state(&self) -> bool {
        !matches!(self, Self::Activity(_))
    }
}

/// Sends events to the UI. `emit` never waits and never fails: a slow or
/// closed webview changes nothing in the core. The UI reads the state again
/// when it sees a gap or gets `core://resync` (design 8.2 and 8.3).
pub trait EventSink: Send + Sync {
    fn emit(&self, event: UiEvent);
}

/// The fan-out point of the events (`docs/design-phone.md`, section 6.2).
///
/// It holds one target for the window (the [`TauriSink`] of the app) and a
/// list of other targets: the lanes of each connected phone (issue 2.1).
/// `emit` takes one lock, gives the event to the window and to each other
/// target, and returns. It does no other work under the lock and never
/// waits, so each screen sees the same order and a slow phone never delays
/// the window, the hub or another phone. Each target must therefore keep
/// the rule of [`EventSink::emit`]: it never waits. Two more rules hold for
/// each target, because its `emit` runs under the lock:
///
/// - It never calls back into the same `FanoutSink` (`emit`, `add_target`,
///   `remove_target`, `target_count`): the lock is not reentrant, so the
///   thread would lock itself.
/// - It never panics: a panic under the lock goes into the caller of
///   `emit`, for example the task of the hub.
///
/// The `lost` mark of the activity lane (`ActivityEvent::lost`) is not a
/// part of an event that `emit` gets: each lane sets it when it drops an
/// activity event. So `FanoutSink` passes each activity event as it is, and
/// the lanes of a phone (issue 2.1) set their own mark.
///
/// An add or a remove of a target takes the same lock, so a new target gets
/// each event that `emit` starts after the add, and no event before it.
///
/// The window gets each event. Another target gets only an event that the
/// surface lets a phone get ([`phone_may_get`]): never `remote://changed`,
/// which holds the live pairing code. The target of a phone applies the
/// rule of the open room itself (section 6.3).
///
/// Issue 2.1 adds a second kind of target, [`PhoneTarget`] (the lanes of a
/// phone). `emit` makes one [`PhoneEvent`] before the lock, only when a
/// phone target is there, and gives each phone an `Arc` of it under the
/// lock: the JSON of a large message body is made one time, and no copy is
/// made for each phone.
pub struct FanoutSink {
    targets: Mutex<Targets>,
    /// The count of phone targets. `emit` reads it before the lock, so that
    /// it makes the [`PhoneEvent`] outside the lock, and only when a phone
    /// is there.
    phones: AtomicUsize,
}

/// The targets of a [`FanoutSink`].
struct Targets {
    window: Arc<dyn EventSink>,
    others: Vec<(TargetId, Arc<dyn EventSink>)>,
    /// Issue 2.1: the second kind of target, the lanes of a phone. Each one
    /// gets the same shared [`PhoneEvent`].
    phones: Vec<(TargetId, Arc<dyn PhoneTarget>)>,
    next: u64,
}

/// The ID of a target that [`FanoutSink::add_target`] or
/// [`FanoutSink::add_phone`] added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TargetId(u64);

/// Phone issue 2.1 (`docs/design-phone.md`, section 6.2): one event for each
/// phone, made one time for all phones and outside the lock of
/// [`FanoutSink::emit`]. Each phone target gets an `Arc` of it, so a large
/// message body is never copied once for each phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneEvent {
    /// A state event, with the JSON of its payload as the window gets it.
    State {
        name: &'static str,
        payload: Box<str>,
    },
    /// A `member://activity` event. The lanes of a phone apply the rule of
    /// the open room and the join of live texts to it, and write its JSON
    /// at the send.
    Activity(ActivityEvent),
    /// A state event whose payload did not serialize. A phone gets a
    /// `core://resync` in its place.
    Unwritable { name: &'static str },
}

impl PhoneEvent {
    /// The event for the phones. The caller checks [`phone_may_get`] first:
    /// `remote://changed` never gets here.
    pub fn of(event: &UiEvent) -> Self {
        if let UiEvent::Activity(activity) = event {
            return Self::Activity(activity.clone());
        }
        let name = event.name();
        match payload_json(event) {
            Ok(payload) => Self::State {
                name,
                payload: payload.into_boxed_str(),
            },
            Err(error) => {
                tracing::warn!(event = name, %error, "an event for the phones did not serialize");
                Self::Unwritable { name }
            }
        }
    }

    /// The event name.
    pub fn name(&self) -> &'static str {
        match self {
            Self::State { name, .. } | Self::Unwritable { name } => name,
            Self::Activity(_) => MEMBER_ACTIVITY,
        }
    }
}

/// The JSON of the payload of `event`, as the window gets it.
///
/// # Errors
///
/// The error of `serde_json`.
pub fn payload_json(event: &UiEvent) -> serde_json::Result<String> {
    match event {
        UiEvent::RoomChanged(room) => serde_json::to_string(room),
        UiEvent::MemberChanged(member) => serde_json::to_string(member),
        UiEvent::MessageAppended(message) => serde_json::to_string(message),
        UiEvent::Activity(activity) => serde_json::to_string(activity),
        UiEvent::ProvidersChanged(providers) => serde_json::to_string(providers),
        UiEvent::RoomEvent(event) => serde_json::to_string(event),
        UiEvent::ApprovalChanged(approval) => serde_json::to_string(approval),
        UiEvent::RoomDeleted(deleted) => serde_json::to_string(deleted),
        UiEvent::DataChanged(changed) => serde_json::to_string(changed),
        UiEvent::RemoteChanged(view) => serde_json::to_string(view),
    }
}

/// Phone issue 2.1: the lanes of one phone, as a target of [`FanoutSink`].
/// `push` runs under the lock of `emit`, so it keeps the rules of a target:
/// it never waits, never calls back into the same `FanoutSink`, and never
/// panics.
pub trait PhoneTarget: Send + Sync {
    fn push(&self, event: &Arc<PhoneEvent>);
}

impl FanoutSink {
    /// A fan-out point with the window as its only target.
    pub fn new(window: Arc<dyn EventSink>) -> Self {
        Self {
            targets: Mutex::new(Targets {
                window,
                others: Vec::new(),
                phones: Vec::new(),
                next: 0,
            }),
            phones: AtomicUsize::new(0),
        }
    }

    /// Adds a target, under the lock of `emit`. It gets each event that
    /// `emit` starts after this call.
    pub fn add_target(&self, target: Arc<dyn EventSink>) -> TargetId {
        let mut targets = self.lock();
        let id = TargetId(targets.next);
        targets.next += 1;
        targets.others.push((id, target));
        id
    }

    /// Phone issue 2.1: adds the lanes of a phone, under the lock of `emit`.
    /// They get each event that `emit` starts after this call and that a
    /// phone may get ([`phone_may_get`]).
    pub fn add_phone(&self, target: Arc<dyn PhoneTarget>) -> TargetId {
        let mut targets = self.lock();
        let id = TargetId(targets.next);
        targets.next += 1;
        targets.phones.push((id, target));
        self.phones.store(targets.phones.len(), Ordering::SeqCst);
        id
    }

    /// Removes a target of either kind, under the lock of `emit`. It gets no
    /// event that `emit` starts after this call. `false` when the target is
    /// not there.
    pub fn remove_target(&self, id: TargetId) -> bool {
        let mut targets = self.lock();
        let before = targets.others.len() + targets.phones.len();
        targets.others.retain(|(target, _)| *target != id);
        targets.phones.retain(|(target, _)| *target != id);
        self.phones.store(targets.phones.len(), Ordering::SeqCst);
        targets.others.len() + targets.phones.len() != before
    }

    /// The count of targets other than the window, of both kinds.
    pub fn target_count(&self) -> usize {
        let targets = self.lock();
        targets.others.len() + targets.phones.len()
    }

    fn lock(&self) -> MutexGuard<'_, Targets> {
        self.targets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for FanoutSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FanoutSink")
            .field("targets", &self.target_count())
            .finish_non_exhaustive()
    }
}

impl EventSink for FanoutSink {
    fn emit(&self, event: UiEvent) {
        let for_phones = phone_may_get(event.name());
        // The serialization for the phones runs before the lock, one time
        // for all phones. A phone that comes between this read and the lock
        // does not get the event: its `emit` started before the add.
        let shared = (for_phones && self.phones.load(Ordering::SeqCst) > 0)
            .then(|| Arc::new(PhoneEvent::of(&event)));
        let targets = self.lock();
        if let Some(shared) = &shared {
            for (_, phone) in &targets.phones {
                phone.push(shared);
            }
        }
        if targets.others.is_empty() || !for_phones {
            targets.window.emit(event);
            return;
        }
        targets.window.emit(event.clone());
        for (_, target) in &targets.others {
            target.emit(event.clone());
        }
    }
}

/// The sink of the app: it sends each event to the webview.
///
/// `AppHandle::emit` can wait until the main thread runs the script of the
/// event. The hub and the member actors must never wait for the webview, so
/// `emit` only puts the event in a queue, and one thread of the sink sends
/// the events in the order of `emit` (`docs/design.md`, section 8.2):
///
/// - State events wait in a lane of [`CAPACITY`]`.state` events. When the
///   lane is full, the event is lost, and a `core://resync` takes the place
///   of the last lost event in the order. Thus the UI gets each older event
///   first, then the resync, and reads each snapshot again.
/// - A state event or a resync that Tauri cannot send is a debt. When
///   events wait at that moment, a resync goes after them. When nothing
///   waits, the next pushed event carries the resync, just before itself.
///   No event, no new try, so a closed webview does not make a loop.
/// - Activity events wait in a lane of [`CAPACITY`]`.activity` events. When
///   the lane is full, the oldest activity event is dropped. Activity never
///   pushes out a state event.
/// - #515: a dropped activity event leaves a mark of its member: the event
///   with no text, with the count of the dropped events of that member in
///   `lost`, at the place of the last one of them. Each member has at most
///   one mark that waits, so the marks need no limit, and they are never
///   dropped. The UI thus knows that its live text of that member has a gap
///   (`docs/design-agent-view.md`, section 4.2).
///
/// The log gets one warning when a stall starts and one line with the count
/// when it ends. It holds the event name, never the payload.
pub struct TauriSink<R: Runtime> {
    queue: EventQueue,
    runtime: PhantomData<fn() -> R>,
}

impl<R: Runtime> TauriSink<R> {
    /// A sink that sends to the windows of `app`. It starts the thread of the
    /// sink. The thread stops when the sink is dropped.
    pub fn new(app: AppHandle<R>) -> Self {
        let queue = EventQueue::start(
            CAPACITY,
            move |outgoing| send_to_webview(&app, outgoing).map_err(|error| error.to_string()),
            log_notice,
        );
        Self {
            queue,
            runtime: PhantomData,
        }
    }
}

impl<R: Runtime> EventSink for TauriSink<R> {
    fn emit(&self, event: UiEvent) {
        self.queue.push(event);
    }
}

/// What the thread of a [`TauriSink`] sends.
// A resync is rare and the queue holds events, so a box of each event
// would cost more than the size of the rare small variant.
#[expect(
    clippy::large_enum_variant,
    reason = "a resync is rare; each event would need a box"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outgoing {
    Event(UiEvent),
    Resync(CoreResync),
}

impl Outgoing {
    fn name(&self) -> &'static str {
        match self {
            Self::Event(event) => event.name(),
            Self::Resync(_) => CORE_RESYNC,
        }
    }
}

/// Sends one event with its name and its typed payload to all windows.
fn send_to_webview<R: Runtime>(app: &AppHandle<R>, outgoing: &Outgoing) -> tauri::Result<()> {
    let name = outgoing.name();
    match outgoing {
        Outgoing::Event(UiEvent::RoomChanged(room)) => app.emit(name, room),
        Outgoing::Event(UiEvent::MemberChanged(member)) => app.emit(name, member),
        Outgoing::Event(UiEvent::MessageAppended(message)) => app.emit(name, message),
        Outgoing::Event(UiEvent::Activity(activity)) => app.emit(name, activity),
        Outgoing::Event(UiEvent::ProvidersChanged(providers)) => app.emit(name, providers),
        Outgoing::Event(UiEvent::RoomEvent(event)) => app.emit(name, event),
        Outgoing::Event(UiEvent::ApprovalChanged(approval)) => app.emit(name, approval),
        Outgoing::Event(UiEvent::RoomDeleted(deleted)) => app.emit(name, deleted),
        Outgoing::Event(UiEvent::DataChanged(changed)) => app.emit(name, changed),
        Outgoing::Event(UiEvent::RemoteChanged(view)) => app.emit(name, view),
        Outgoing::Resync(resync) => app.emit(name, resync),
    }
}

/// The size of each lane of the queue.
#[derive(Debug, Clone, Copy)]
struct Capacity {
    state: usize,
    activity: usize,
}

/// The lanes of a [`TauriSink`]. A webview that is slow for a few seconds
/// loses no state event.
const CAPACITY: Capacity = Capacity {
    state: STATE_LANE,
    activity: ACTIVITY_LANE,
};

/// The entries of the state lane of the window, and of each phone
/// (`docs/design-phone.md`, section 6.3).
pub const STATE_LANE: usize = 1024;
/// The entries of the activity lane of the window, and of each phone.
pub const ACTIVITY_LANE: usize = 256;

/// A log line that a change of the lanes asks for. The lanes hold no logger,
/// so that a test can read their decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Notice {
    /// The first state event of a stall is lost.
    StateStallStarted,
    /// The first activity event of a stall is dropped.
    ActivityStallStarted,
    /// The activity lane is empty again after a stall.
    ActivityStallEnded { dropped: u64 },
    /// The first send of a failure stall failed: Tauri cannot send `event`.
    SendStallStarted { event: &'static str, error: String },
    /// A send works again after `failures` failed sends.
    SendStallEnded { failures: u64 },
}

/// The next thing to send, and the log line that its take asks for.
#[derive(Debug)]
struct Taken {
    outgoing: Outgoing,
    notice: Option<Notice>,
}

/// The two lanes and the resync that is due. Each pushed event gets the next
/// number of one order, and [`Lanes::take`] gives the smallest number first.
/// This is the order of `emit`, also between the lanes.
#[derive(Debug)]
struct Lanes {
    capacity: Capacity,
    next_order: u64,
    state: VecDeque<(u64, UiEvent)>,
    activity: VecDeque<(u64, UiEvent)>,
    /// #515: the marks of the dropped activity events, at most one for each
    /// member, oldest first (see [`Lanes::mark_lost`]).
    marks: VecDeque<(u64, ActivityEvent)>,
    /// The resync that is due: its place in the order (the place of the last
    /// lost state event), and the count of lost state events.
    resync: Option<(u64, u64)>,
    /// State events that the thread could not send, also those of a resync
    /// that it could not send. The next pushed event carries a resync for
    /// them (see [`Lanes::send_failed`]).
    owed: u64,
    /// The activity events dropped in the current stall.
    activity_dropped: u64,
    /// The sink is dropped. The thread stops when nothing waits.
    closed: bool,
}

impl Lanes {
    fn new(capacity: Capacity) -> Self {
        Self {
            capacity,
            next_order: 0,
            state: VecDeque::new(),
            activity: VecDeque::new(),
            marks: VecDeque::new(),
            resync: None,
            owed: 0,
            activity_dropped: 0,
            closed: false,
        }
    }

    /// Puts an event in its lane. It never waits.
    fn push(&mut self, event: UiEvent) -> Option<Notice> {
        let order = self.next_order;
        self.next_order += 1;
        // A send failed earlier, when nothing waited. The resync goes just
        // before this event: after each older event, and one new try for
        // each new event.
        self.owe_resync_at(order);
        if event.is_state() {
            if self.state.len() >= self.capacity.state {
                return self.lose(order);
            }
            self.state.push_back((order, event));
            return None;
        }
        let mut dropped = None;
        if self.capacity.activity == 0 {
            dropped = Some((order, event));
        } else {
            if self.activity.len() >= self.capacity.activity {
                // The oldest live text goes. The newest stays.
                dropped = self.activity.pop_front();
            }
            self.activity.push_back((order, event));
        }
        let (at, dropped) = dropped?;
        if let UiEvent::Activity(activity) = dropped {
            self.mark_lost(at, activity);
        }
        self.activity_dropped += 1;
        (self.activity_dropped == 1).then_some(Notice::ActivityStallStarted)
    }

    /// #515: the activity event at `order` is dropped. The mark of its member
    /// takes its place: the event with no text and with the count of each
    /// dropped event of that member since its last mark went out. Drops come
    /// in the order of push, so `order` is newer than each mark, and the
    /// list stays in order.
    fn mark_lost(&mut self, order: u64, mut event: ActivityEvent) {
        let earlier = self
            .marks
            .iter()
            .position(|(_, mark)| mark.member_id == event.member_id)
            .and_then(|index| self.marks.remove(index))
            .map_or(0, |(_, mark)| mark.lost.unwrap_or(0));
        event.text = None;
        event.whole = false;
        event.skipped = None;
        event.lost = Some(earlier.saturating_add(1));
        self.marks.push_back((order, event));
    }

    /// The new state event at `order` does not fit in its lane. The resync
    /// moves to its place, so that it comes after each older event. `order`
    /// is the newest number, so the marker only moves forward.
    fn lose(&mut self, order: u64) -> Option<Notice> {
        match &mut self.resync {
            Some((at, lost)) => {
                *at = order;
                *lost += 1;
                None
            }
            None => {
                self.resync = Some((order, 1));
                Some(Notice::StateStallStarted)
            }
        }
    }

    /// The thread could not send `taken`. A state event or a resync becomes a
    /// debt. A failed activity event is only lost.
    ///
    /// When events or a resync wait, the debt becomes a resync after them, at
    /// the next number of the order. Thus a quiet core does not keep the
    /// debt when the events that wait are sent. When nothing waits, the next
    /// pushed event carries the debt. A new try needs events that wait, and
    /// only a push adds them, so a closed webview does not make a loop: each
    /// failure gives at most one new try.
    fn send_failed(&mut self, taken: &Taken) {
        match &taken.outgoing {
            Outgoing::Event(event) if event.is_state() => self.owed += 1,
            Outgoing::Resync(resync) => self.owed += u64::from(resync.lost),
            Outgoing::Event(_) => {}
        }
        let waits = !self.state.is_empty()
            || !self.activity.is_empty()
            || !self.marks.is_empty()
            || self.resync.is_some();
        if self.owed > 0 && waits {
            let order = self.next_order;
            self.next_order += 1;
            self.owe_resync_at(order);
        }
    }

    /// Moves the debt into the resync, at `order`. A resync that waits keeps
    /// its count and moves to `order`, which is newer than its place.
    fn owe_resync_at(&mut self, order: u64) {
        if self.owed == 0 {
            return;
        }
        let owed = std::mem::take(&mut self.owed);
        let lost = self.resync.map_or(0, |(_, lost)| lost);
        self.resync = Some((order, lost + owed));
    }

    /// Takes the next thing to send, in the order of `push`. `None` when
    /// nothing waits. A resync with the same number as an event goes first.
    fn take(&mut self) -> Option<Taken> {
        let state = self.state.front().map(|(order, _)| *order);
        let activity = self.activity.front().map(|(order, _)| *order);
        let mark = self.marks.front().map(|(order, _)| *order);
        let resync = self.resync.map(|(order, _)| order);
        let first = [state, activity, mark, resync]
            .into_iter()
            .flatten()
            .min()?;
        if resync == Some(first) {
            let (_, lost) = self.resync.take()?;
            let lost = u32::try_from(lost).unwrap_or(u32::MAX);
            return Some(Taken {
                outgoing: Outgoing::Resync(CoreResync { lost }),
                notice: None,
            });
        }
        if state == Some(first) {
            let (_, event) = self.state.pop_front()?;
            return Some(Taken {
                outgoing: Outgoing::Event(event),
                notice: None,
            });
        }
        let event = if mark == Some(first) {
            UiEvent::Activity(self.marks.pop_front()?.1)
        } else {
            self.activity.pop_front()?.1
        };
        let mut notice = None;
        if self.activity.is_empty() && self.marks.is_empty() && self.activity_dropped > 0 {
            notice = Some(Notice::ActivityStallEnded {
                dropped: self.activity_dropped,
            });
            self.activity_dropped = 0;
        }
        Some(Taken {
            outgoing: Outgoing::Event(event),
            notice,
        })
    }
}

fn log_notice(notice: Notice) {
    match notice {
        Notice::StateStallStarted => tracing::warn!(
            "the UI does not take the events fast enough: state events are lost until it does; \
             then the UI gets core://resync"
        ),
        Notice::ActivityStallStarted => tracing::info!(
            "the UI does not take the events fast enough: the oldest live activity is dropped"
        ),
        Notice::ActivityStallEnded { dropped } => {
            tracing::info!(dropped, "the live activity lane is empty again");
        }
        Notice::SendStallStarted { event, error } => tracing::warn!(
            event,
            %error,
            "Tauri cannot send events to the webview; a later core://resync covers them"
        ),
        Notice::SendStallEnded { failures } => {
            tracing::warn!(
                failures,
                "sends to the webview work again after failed sends"
            );
        }
    }
}

/// The lanes, and the signal for the thread.
#[derive(Debug, Default)]
struct Shared {
    lanes: Mutex<Option<Lanes>>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Option<Lanes>> {
        self.lanes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The lanes and the one thread that sends their events.
struct EventQueue {
    shared: Arc<Shared>,
    /// `false` when the thread did not start.
    running: bool,
}

impl EventQueue {
    /// Starts the thread. `send` sends one event. It can wait, fail or panic:
    /// the thread logs it and sends the next event. The thread gives each of
    /// its notices to `notice`. The app gives [`log_notice`], and a test
    /// records them.
    fn start<F, N>(capacity: Capacity, send: F, notice: N) -> Self
    where
        F: FnMut(&Outgoing) -> std::result::Result<(), String> + Send + 'static,
        N: FnMut(Notice) + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        *shared.lock() = Some(Lanes::new(capacity));
        let worker = {
            let shared = Arc::clone(&shared);
            move || run(&shared, send, notice)
        };
        let running = match thread::Builder::new()
            .name("ui-events".to_owned())
            .spawn(worker)
        {
            Ok(_) => true,
            Err(error) => {
                tracing::error!(%error, "cannot start the thread of the UI events; the UI gets no event");
                false
            }
        };
        Self { shared, running }
    }

    /// Puts the event in its lane. It never waits for the webview.
    fn push(&self, event: UiEvent) {
        if !self.running {
            tracing::debug!(
                event = event.name(),
                "no thread sends UI events; the event is dropped"
            );
            return;
        }
        let notice = self
            .shared
            .lock()
            .as_mut()
            .and_then(|lanes| lanes.push(event));
        self.shared.ready.notify_one();
        if let Some(notice) = notice {
            log_notice(notice);
        }
    }
}

impl Drop for EventQueue {
    fn drop(&mut self) {
        if let Some(lanes) = self.shared.lock().as_mut() {
            lanes.closed = true;
        }
        self.shared.ready.notify_one();
    }
}

/// The loop of the thread. It ends when the queue is dropped and nothing
/// waits.
fn run<F, N>(shared: &Shared, mut send: F, mut notice: N)
where
    F: FnMut(&Outgoing) -> std::result::Result<(), String>,
    N: FnMut(Notice),
{
    // The failed sends of the current failure stall.
    let mut failures: u64 = 0;
    loop {
        let taken = {
            let mut guard = shared.lock();
            loop {
                let Some(lanes) = guard.as_mut() else {
                    return;
                };
                if let Some(taken) = lanes.take() {
                    break taken;
                }
                if lanes.closed {
                    return;
                }
                guard = shared
                    .ready
                    .wait(guard)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if let Some(taken_notice) = taken.notice.clone() {
            notice(taken_notice);
        }
        let name = taken.outgoing.name();
        let result = panic::catch_unwind(AssertUnwindSafe(|| send(&taken.outgoing)));
        let error = match result {
            Ok(Ok(())) => {
                if failures > 0 {
                    notice(Notice::SendStallEnded { failures });
                    failures = 0;
                }
                if let Outgoing::Resync(resync) = &taken.outgoing {
                    tracing::warn!(
                        lost = resync.lost,
                        "core://resync sent: the UI reads its state again"
                    );
                }
                continue;
            }
            Ok(Err(error)) => error,
            Err(_) => "the send panicked".to_owned(),
        };
        // The debt first: a reader of the notice then sees the debt.
        if let Some(lanes) = shared.lock().as_mut() {
            lanes.send_failed(&taken);
        }
        failures += 1;
        if failures == 1 {
            notice(Notice::SendStallStarted { event: name, error });
        } else {
            tracing::debug!(event = name, %error, failures, "Tauri cannot send an event to the webview");
        }
    }
}

/// A sink that keeps each event in memory, for tests.
#[derive(Debug, Default)]
pub struct RecordingSink {
    events: Mutex<Vec<UiEvent>>,
}

impl RecordingSink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of each event so far, in the order of `emit`.
    pub fn events(&self) -> Vec<UiEvent> {
        self.lock().clone()
    }

    /// Returns each event so far and empties the sink.
    pub fn take(&self) -> Vec<UiEvent> {
        std::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> MutexGuard<'_, Vec<UiEvent>> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: UiEvent) {
        self.lock().push(event);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;
    use std::time::Duration;

    use super::*;
    use crate::model::{
        ActivityKind, CredentialState, MemberId, ProviderId, ProviderInstall, RoomId, RoomState,
    };

    fn room() -> RoomSummary {
        RoomSummary {
            full_auto_ending: false,
            full_auto: false,
            id: RoomId::from("r"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            last_seq: 0,
            created_at: 0,
            base_branch: None,
            settings: Default::default(),
            pause_reason: None,
            quiet: false,
            needs_routing: 0,
            read_seq: 0,
            close_proposal: None,
            has_moderator: false,
            needs_approval: 0,
            moderator_turns: 0,
            turns_used: 0,
            waiting: 0,
        }
    }

    #[test]
    fn the_recording_sink_keeps_the_order_and_take_empties_it() {
        let sink = Arc::new(RecordingSink::new());
        let dyn_sink: Arc<dyn EventSink> = sink.clone();
        dyn_sink.emit(UiEvent::RoomChanged(room()));
        dyn_sink.emit(UiEvent::ProvidersChanged(vec![ProviderStatus {
            id: ProviderId::from("p"),
            display_name: "P".into(),
            install: ProviderInstall::NotFound,
            missing_flags: Vec::new(),
            credential: CredentialState::Unknown,
            login_command: String::new(),
            probe_failed: false,
            usable: false,
            capabilities: crate::model::CapabilityView::default(),
            source: None,
            version_tested: None,
            route: None,
            api_key_fallback: false,
            texts: Default::default(),
            catalog_note: None,
            moderator_default: None,
        }]));
        let names: Vec<&str> = sink.events().iter().map(UiEvent::name).collect();
        assert_eq!(names, [ROOM_CHANGED, PROVIDERS_CHANGED]);
        assert_eq!(sink.take().len(), 2);
        assert!(sink.events().is_empty());
    }

    /// A state event with a number.
    fn state(n: i64) -> UiEvent {
        UiEvent::RoomChanged(RoomSummary {
            last_seq: n,
            ..room()
        })
    }

    /// An activity event with a number.
    fn activity(n: i64) -> UiEvent {
        UiEvent::Activity(ActivityEvent {
            room_id: RoomId::from("r"),
            member_id: MemberId::from("m"),
            turn_id: None,
            kind: ActivityKind::Text,
            text: Some(n.to_string()),
            tool: None,
            ok: None,
            stop: None,
            whole: false,
            skipped: None,
            lost: None,
        })
    }

    /// A short text for each sent item: `s3` for state 3, `a3` for activity
    /// 3, `resync2` for a resync with 2 lost events.
    fn label(outgoing: &Outgoing) -> String {
        match outgoing {
            Outgoing::Event(UiEvent::RoomChanged(room)) => format!("s{}", room.last_seq),
            Outgoing::Event(UiEvent::Activity(activity)) => match activity.lost {
                Some(lost) => format!("{}:lost{lost}", activity.member_id.as_str()),
                None => format!("a{}", activity.text.as_deref().unwrap_or_default()),
            },
            Outgoing::Event(other) => panic!("unexpected event {}", other.name()),
            Outgoing::Resync(resync) => format!("resync{}", resync.lost),
        }
    }

    /// Takes each item that waits, as labels.
    fn drain(lanes: &mut Lanes) -> Vec<String> {
        std::iter::from_fn(|| lanes.take())
            .map(|taken| label(&taken.outgoing))
            .collect()
    }

    const SMALL: Capacity = Capacity {
        state: 3,
        activity: 2,
    };

    #[test]
    fn the_lanes_keep_the_order_of_push_across_both_lanes() {
        let mut lanes = Lanes::new(SMALL);
        for event in [state(1), activity(1), state(2), activity(2), state(3)] {
            assert_eq!(lanes.push(event), None);
        }
        assert_eq!(drain(&mut lanes), ["s1", "a1", "s2", "a2", "s3"]);
    }

    #[test]
    fn a_full_state_lane_gives_one_resync_after_each_older_event() {
        let mut lanes = Lanes::new(SMALL);
        let notices: Vec<Option<Notice>> = (1..=6).map(|n| lanes.push(state(n))).collect();
        // s4 starts the stall. s5 and s6 are lost in the same stall.
        assert_eq!(
            notices,
            [
                None,
                None,
                None,
                Some(Notice::StateStallStarted),
                None,
                None
            ]
        );
        // Two items leave the lane. A later event takes a place after the
        // resync, because it is newer than each lost event.
        assert_eq!(label(&lanes.take().unwrap().outgoing), "s1");
        assert_eq!(lanes.push(state(7)), None);
        assert_eq!(drain(&mut lanes), ["s2", "s3", "resync3", "s7"]);

        // A new stall later: one more resync, with its own count.
        for n in 8..=12 {
            lanes.push(state(n));
        }
        assert_eq!(drain(&mut lanes), ["s8", "s9", "s10", "resync2"]);
    }

    #[test]
    fn activity_drops_its_oldest_event_and_never_pushes_out_a_state_event() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(state(1));
        let notices: Vec<Option<Notice>> = (1..=50).map(|n| lanes.push(activity(n))).collect();
        assert_eq!(notices[2], Some(Notice::ActivityStallStarted));
        assert!(notices.iter().filter(|notice| notice.is_some()).count() == 1);
        lanes.push(state(2));
        let mut taken = Vec::new();
        let mut ended = Vec::new();
        while let Some(item) = lanes.take() {
            taken.push(label(&item.outgoing));
            ended.extend(item.notice);
        }
        // #515: the 48 dropped events leave one mark, at the place of a48.
        assert_eq!(taken, ["s1", "m:lost48", "a49", "a50", "s2"]);
        assert_eq!(ended, [Notice::ActivityStallEnded { dropped: 48 }]);

        // The count starts again at the next stall.
        for n in 1..=3 {
            lanes.push(activity(n));
        }
        let ended: Vec<Notice> = std::iter::from_fn(|| lanes.take())
            .filter_map(|item| item.notice)
            .collect();
        assert_eq!(ended, [Notice::ActivityStallEnded { dropped: 1 }]);
    }

    /// An activity event of `member` with a kind and a text.
    fn activity_of(member: &str, kind: ActivityKind, text: &str) -> UiEvent {
        UiEvent::Activity(ActivityEvent {
            room_id: RoomId::from("r"),
            member_id: MemberId::from(member),
            turn_id: Some(crate::model::TurnId::from("t")),
            kind,
            text: Some(text.to_owned()),
            tool: None,
            ok: None,
            stop: None,
            whole: true,
            skipped: Some(3),
            lost: None,
        })
    }

    /// #515: a full activity lane leaves one mark for each member, at the
    /// place of its last dropped event, with the count of its dropped events.
    /// The mark has the kind and the turn of that event, and no text. The
    /// marks are never dropped, also when the core pushes on.
    #[test]
    fn a_dropped_activity_leaves_a_mark_of_its_member_with_the_count() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(activity_of("x", ActivityKind::Text, "x1"));
        lanes.push(activity_of("y", ActivityKind::Text, "y1"));
        // x1 goes, then y1, then x2.
        lanes.push(activity_of("x", ActivityKind::Text, "x2"));
        lanes.push(activity_of("x", ActivityKind::ToolCall, "x3"));
        lanes.push(activity_of("z", ActivityKind::Text, "z1"));
        lanes.push(activity_of("z", ActivityKind::Text, "z2"));
        // x2 and x3 are dropped too. The lane holds z1 and z2.
        let taken: Vec<Outgoing> = std::iter::from_fn(|| lanes.take())
            .map(|item| item.outgoing)
            .collect();
        let labels: Vec<String> = taken.iter().map(label).collect();
        assert_eq!(labels, ["y:lost1", "x:lost3", "az1", "az2"]);
        let Outgoing::Event(UiEvent::Activity(mark)) = &taken[1] else {
            panic!("not an activity");
        };
        assert_eq!(
            mark.kind,
            ActivityKind::ToolCall,
            "the kind of the last dropped event"
        );
        assert_eq!(mark.turn_id, Some(crate::model::TurnId::from("t")));
        assert_eq!(
            (mark.text.as_deref(), mark.whole, mark.skipped),
            (None, false, None)
        );

        // A mark that went out starts a new count.
        lanes.push(activity_of("x", ActivityKind::Text, "x4"));
        lanes.push(activity_of("x", ActivityKind::Text, "x5"));
        lanes.push(activity_of("x", ActivityKind::Text, "x6"));
        assert_eq!(drain(&mut lanes), ["x:lost1", "ax5", "ax6"]);
    }

    /// #515: a long stall of many members, with a slow UI: each activity
    /// event arrives, or a mark of its member counts it, and the marks keep
    /// the order of push among the state events. Each member has at most one
    /// mark that waits.
    #[test]
    fn each_activity_event_arrives_or_a_mark_counts_it() {
        let mut lanes = Lanes::new(SMALL);
        let mut labels = Vec::new();
        for n in 0..1000 {
            let member = format!("m{}", n % 5);
            lanes.push(activity_of(&member, ActivityKind::Text, &n.to_string()));
            if n % 100 == 50 {
                lanes.push(state(n));
            }
            assert!(lanes.marks.len() <= 5);
            // The UI takes one item for each 7 pushes.
            if n % 7 == 0 {
                labels.extend(lanes.take().map(|item| label(&item.outgoing)));
            }
        }
        labels.extend(drain(&mut lanes));
        let arrived = labels.iter().filter(|label| label.starts_with('a')).count();
        let lost: usize = labels
            .iter()
            .filter_map(|label| label.split(":lost").nth(1))
            .map(|count| count.parse::<usize>().unwrap())
            .sum();
        assert!(lost > 500, "{labels:?}");
        assert_eq!(arrived + lost, 1000);
        // Each state event arrives, in the order of push.
        let states: Vec<&String> = labels
            .iter()
            .filter(|label| label.starts_with('s'))
            .collect();
        assert_eq!(states.len(), 10);
        assert_eq!(labels.last().map(String::as_str), Some("a999"));
    }

    #[test]
    fn a_failed_send_gives_a_resync_after_the_events_that_wait() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(state(1));
        lanes.push(activity(1));
        lanes.push(state(2));
        let first = lanes.take().unwrap();
        lanes.send_failed(&first);
        // The resync goes after the events that wait, so a quiet core does
        // not keep the debt. A later push goes after the resync.
        assert_eq!(label(&lanes.take().unwrap().outgoing), "a1");
        lanes.push(state(3));
        assert_eq!(drain(&mut lanes), ["s2", "resync1", "s3"]);
        // With no push, the resync comes too.
        lanes.push(state(4));
        lanes.push(state(5));
        let s4 = lanes.take().unwrap();
        lanes.send_failed(&s4);
        assert_eq!(drain(&mut lanes), ["s5", "resync1"]);
        assert_eq!(lanes.owed, 0);
    }

    #[test]
    fn a_failed_send_when_nothing_waits_is_a_debt_that_the_next_pushed_event_carries() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(state(1));
        let first = lanes.take().unwrap();
        lanes.send_failed(&first);
        assert!(lanes.take().is_none());
        // The next pushed event carries the resync, just before itself.
        lanes.push(state(2));
        assert_eq!(drain(&mut lanes), ["resync1", "s2"]);
        // A failed activity send is no debt, also when events wait.
        lanes.push(activity(1));
        lanes.push(state(3));
        let taken = lanes.take().unwrap();
        lanes.send_failed(&taken);
        lanes.push(state(4));
        assert_eq!(drain(&mut lanes), ["s3", "s4"]);
    }

    #[test]
    fn a_failed_resync_is_kept_and_tried_once_for_each_failure_or_new_event() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(state(1));
        let taken = lanes.take().unwrap();
        lanes.send_failed(&taken);
        lanes.push(state(2));
        // The resync fails too. s2 waits, so a new resync goes after it.
        let resync = lanes.take().unwrap();
        assert_eq!(label(&resync.outgoing), "resync1");
        lanes.send_failed(&resync);
        // s2 fails. The resync waits, and it moves after the failure with
        // both counts.
        let s2 = lanes.take().unwrap();
        assert_eq!(label(&s2.outgoing), "s2");
        lanes.send_failed(&s2);
        let resync = lanes.take().unwrap();
        assert_eq!(label(&resync.outgoing), "resync2");
        // It fails too. Nothing waits, so nothing is sent again until a new
        // event comes: no loop.
        lanes.send_failed(&resync);
        assert!(lanes.take().is_none());
        // The next event, also an activity event, carries one resync with
        // each lost event.
        lanes.push(activity(1));
        assert_eq!(drain(&mut lanes), ["resync2", "a1"]);
        assert!(lanes.take().is_none());
    }

    #[test]
    fn a_failed_send_during_a_stall_adds_its_count_to_the_resync() {
        let mut lanes = Lanes::new(SMALL);
        for n in 1..=4 {
            lanes.push(state(n));
        }
        // s4 is lost. s1 fails: the resync counts both.
        let s1 = lanes.take().unwrap();
        lanes.send_failed(&s1);
        lanes.push(state(5));
        assert_eq!(drain(&mut lanes), ["s2", "s3", "resync2", "s5"]);
    }

    #[test]
    fn a_failed_resync_keeps_its_full_count_as_a_debt() {
        let mut lanes = Lanes::new(SMALL);
        for n in 1..=5 {
            lanes.push(state(n));
        }
        // s4 and s5 are lost. The resync of both fails when nothing waits.
        for _ in 0..3 {
            lanes.take().unwrap();
        }
        let resync = lanes.take().unwrap();
        assert_eq!(label(&resync.outgoing), "resync2");
        lanes.send_failed(&resync);
        lanes.push(state(6));
        assert_eq!(drain(&mut lanes), ["resync2", "s6"]);
    }

    #[test]
    fn a_loss_a_kept_newer_event_and_a_loss_give_the_resync_after_the_kept_event() {
        let mut lanes = Lanes::new(SMALL);
        for n in 1..=3 {
            lanes.push(state(n));
        }
        assert_eq!(lanes.push(state(4)), Some(Notice::StateStallStarted));
        assert_eq!(label(&lanes.take().unwrap().outgoing), "s1");
        // s5 fits, and it is newer than the lost s4. Then s6 is lost.
        assert_eq!(lanes.push(state(5)), None);
        assert_eq!(lanes.push(state(6)), None);
        assert_eq!(drain(&mut lanes), ["s2", "s3", "s5", "resync2"]);
    }

    #[test]
    fn a_debt_and_a_stall_give_one_resync_with_both_counts() {
        let mut lanes = Lanes::new(SMALL);
        lanes.push(state(0));
        let taken = lanes.take().unwrap();
        lanes.send_failed(&taken);
        for n in 1..=4 {
            lanes.push(state(n));
        }
        // s1 carries the debt. s4 does not fit: the marker moves to it.
        assert_eq!(drain(&mut lanes), ["s1", "s2", "s3", "resync2"]);
    }

    /// A small random source with a seed, so that each run is the same.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % limit
        }
    }

    /// A model of the core, the lanes and the UI. The core changes one of a
    /// few values and pushes a state event with the full value, or pushes
    /// activity. The thread takes items and its send can fail. The UI applies
    /// each event that arrives, and on a resync reads each value again (the
    /// read starts after the resync). At the end each send works. With no
    /// debt left, the UI must show each value of the core. Then the core
    /// pushes one more event (the rule of design 8.2: a debt waits for the
    /// next event), and the UI must show each value of the core.
    #[test]
    fn a_random_model_with_stalls_and_failed_sends_always_ends_in_the_state_of_a_read() {
        const KEYS: u64 = 4;
        let mut differ = 0;
        let mut quiet_differ = 0;
        for seed in 1..=20_000_u64 {
            let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut lanes = Lanes::new(SMALL);
            let mut core = vec![0_i64; KEYS as usize];
            let mut ui = core.clone();
            let mut version = 0_i64;
            let mut push = |lanes: &mut Lanes, core: &mut Vec<i64>, key: u64| {
                version += 1;
                core[key as usize] = version;
                lanes.push(UiEvent::RoomChanged(RoomSummary {
                    id: RoomId::from(key.to_string().as_str()),
                    last_seq: version,
                    ..room()
                }));
            };
            let deliver = |outgoing: &Outgoing, ui: &mut Vec<i64>, core: &[i64]| match outgoing {
                Outgoing::Event(UiEvent::RoomChanged(room)) => {
                    ui[room.id.as_str().parse::<usize>().unwrap()] = room.last_seq;
                }
                Outgoing::Event(_) => {}
                Outgoing::Resync(_) => ui.copy_from_slice(core),
            };
            for _ in 0..random.below(60) + 1 {
                match random.below(10) {
                    0..=3 => {
                        let key = random.below(KEYS);
                        push(&mut lanes, &mut core, key);
                    }
                    4 => {
                        lanes.push(activity(0));
                    }
                    _ => {
                        if let Some(taken) = lanes.take() {
                            // A send fails one time in four.
                            if random.below(4) == 0 {
                                lanes.send_failed(&taken);
                            } else {
                                deliver(&taken.outgoing, &mut ui, &core);
                            }
                        }
                    }
                }
            }
            // Each send works, and the core is quiet. Only a debt that the
            // failure of the last thing to send left can keep an old value.
            while let Some(taken) = lanes.take() {
                deliver(&taken.outgoing, &mut ui, &core);
            }
            if lanes.owed == 0 && ui != core {
                quiet_differ += 1;
            }
            let key = random.below(KEYS);
            push(&mut lanes, &mut core, key);
            while let Some(taken) = lanes.take() {
                deliver(&taken.outgoing, &mut ui, &core);
            }
            if ui != core {
                differ += 1;
            }
        }
        assert_eq!(
            quiet_differ, 0,
            "quiet runs with no debt that do not end in the state of a read"
        );
        assert_eq!(differ, 0, "runs that do not end in the state of a read");
    }

    const LIMIT: Duration = Duration::from_secs(10);

    #[test]
    fn the_thread_sends_in_order_and_a_slow_send_does_not_block_push() {
        let (inside_tx, inside_rx) = std_mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std_mpsc::channel::<()>();
        let (sent_tx, sent_rx) = std_mpsc::channel();
        let queue = EventQueue::start(
            SMALL,
            move |outgoing| {
                let text = label(outgoing);
                if text == "s0" {
                    // The first send waits until the test opens the gate.
                    inside_tx.send(()).unwrap();
                    gate_rx.recv().unwrap();
                }
                sent_tx.send(text).unwrap();
                Ok(())
            },
            log_notice,
        );
        queue.push(state(0));
        inside_rx.recv_timeout(LIMIT).unwrap();
        // The thread waits in the send of s0. No push waits: s1 to s3 fill
        // the lane, s4 and s5 are lost, a1 is dropped for a3 and leaves a
        // mark in its place (#515).
        for event in [state(1), activity(1), state(2), activity(2), state(3)] {
            queue.push(event);
        }
        for event in [state(4), activity(3), state(5)] {
            queue.push(event);
        }
        gate_tx.send(()).unwrap();
        let sent: Vec<String> = (0..8)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(
            sent,
            ["s0", "s1", "m:lost1", "s2", "a2", "s3", "a3", "resync2"]
        );
        queue.push(state(6));
        assert_eq!(sent_rx.recv_timeout(LIMIT).unwrap(), "s6");
    }

    #[test]
    fn a_failed_or_panicked_send_does_not_stop_the_thread_and_each_failure_stall_logs_twice() {
        let (inside_tx, inside_rx) = std_mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std_mpsc::channel::<()>();
        let (sent_tx, sent_rx) = std_mpsc::channel();
        let (notice_tx, notice_rx) = std_mpsc::channel();
        let closed = || Err("the webview is closed".to_owned());
        let queue = EventQueue::start(
            CAPACITY,
            move |outgoing| {
                let text = label(outgoing);
                match text.as_str() {
                    "s0" => {
                        // The first send waits until each event waits.
                        inside_tx.send(()).unwrap();
                        gate_rx.recv().unwrap();
                        closed()
                    }
                    "s1" => panic!("a send panicked"),
                    "a1" | "s3" => closed(),
                    _ => {
                        sent_tx.send(text).unwrap();
                        Ok(())
                    }
                }
            },
            move |notice| {
                let _ = notice_tx.send(notice);
            },
        );
        queue.push(state(0));
        inside_rx.recv_timeout(LIMIT).unwrap();
        for event in [state(1), activity(1), state(2)] {
            queue.push(event);
        }
        gate_tx.send(()).unwrap();
        // s0 and s1 are a debt, and the lost activity is no debt. Events
        // waited at the failures, so one resync for both comes after s2,
        // with no new event.
        let sent: Vec<String> = (0..2)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(sent, ["s2", "resync2"]);
        // A new failure stall, when nothing waits: the next event carries
        // the resync.
        queue.push(state(3));
        let started = notice_rx.recv_timeout(LIMIT).unwrap();
        let ended = notice_rx.recv_timeout(LIMIT).unwrap();
        let restarted = notice_rx.recv_timeout(LIMIT).unwrap();
        queue.push(state(4));
        let sent: Vec<String> = (0..2)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(sent, ["resync1", "s4"]);
        let closed_text = "the webview is closed".to_owned();
        assert_eq!(
            [
                started,
                ended,
                restarted,
                notice_rx.recv_timeout(LIMIT).unwrap()
            ],
            [
                Notice::SendStallStarted {
                    event: ROOM_CHANGED,
                    error: closed_text.clone()
                },
                Notice::SendStallEnded { failures: 3 },
                Notice::SendStallStarted {
                    event: ROOM_CHANGED,
                    error: closed_text
                },
                Notice::SendStallEnded { failures: 1 },
            ]
        );
        drop(queue);
        assert!(notice_rx.recv_timeout(LIMIT).is_err());
    }

    /// The view of remote access that is off.
    fn remote_off() -> UiEvent {
        UiEvent::RemoteChanged(Box::new(RemoteAccessView {
            state: aichatrooms_remote::view::RemoteState::Off,
            checked: false,
            system_warning: None,
            start_at_login: false,
            start_at_login_unknown: false,
            stay_awake: aichatrooms_remote::view::StayAwake::default(),
            own_relay: None,
            phones: Vec::new(),
            pairing: None,
        }))
    }

    fn data(part: DataPart) -> UiEvent {
        UiEvent::DataChanged(DataChanged { part })
    }

    fn names(sink: &RecordingSink) -> Vec<&'static str> {
        sink.events().iter().map(UiEvent::name).collect()
    }

    #[test]
    fn the_fanout_gives_the_window_each_event_in_the_order_of_emit() {
        let window = Arc::new(RecordingSink::new());
        let fanout = FanoutSink::new(window.clone());
        let events = [
            state(1),
            activity(1),
            data(DataPart::Templates),
            remote_off(),
            state(2),
        ];
        for event in events.clone() {
            fanout.emit(event);
        }
        // With no other target, the window gets the same events as the sink
        // of today, in the same order.
        assert_eq!(window.events(), events);
        assert_eq!(fanout.target_count(), 0);
    }

    #[test]
    fn a_target_gets_only_what_a_phone_may_get_and_the_window_order_does_not_change() {
        let window = Arc::new(RecordingSink::new());
        let fanout = FanoutSink::new(window.clone());
        let phone = Arc::new(RecordingSink::new());
        fanout.emit(state(0));
        let id = fanout.add_target(phone.clone());
        let events = [
            state(1),
            remote_off(),
            activity(1),
            data(DataPart::AgentDefaults),
            state(2),
        ];
        for event in events.clone() {
            fanout.emit(event);
        }
        let mut expected_window = vec![state(0)];
        expected_window.extend(events);
        assert_eq!(window.events(), expected_window);
        // No event before the add, and never remote://changed.
        assert_eq!(
            names(&phone),
            [ROOM_CHANGED, MEMBER_ACTIVITY, DATA_CHANGED, ROOM_CHANGED]
        );

        assert!(fanout.remove_target(id));
        assert!(!fanout.remove_target(id));
        fanout.emit(state(3));
        assert_eq!(phone.events().len(), 4, "no event after the remove");
        assert_eq!(window.events().len(), 7);
    }

    #[test]
    fn two_targets_and_the_window_see_one_order_also_from_many_threads() {
        let window = Arc::new(RecordingSink::new());
        let fanout = Arc::new(FanoutSink::new(window.clone()));
        let first = Arc::new(RecordingSink::new());
        let second = Arc::new(RecordingSink::new());
        fanout.add_target(first.clone());
        fanout.add_target(second.clone());
        let threads: Vec<_> = (0..4)
            .map(|worker| {
                let fanout = Arc::clone(&fanout);
                thread::spawn(move || {
                    for n in 0..200 {
                        fanout.emit(state(worker * 1000 + n));
                    }
                })
            })
            .collect();
        for handle in threads {
            handle.join().unwrap();
        }
        let window = window.events();
        assert_eq!(window.len(), 800);
        assert_eq!(first.events(), window);
        assert_eq!(second.events(), window);
    }

    #[test]
    fn the_data_payload_names_the_part_in_snake_case() {
        let json = serde_json::to_value(DataChanged {
            part: DataPart::ApprovalRules,
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({ "part": "approval_rules" }));
        assert_eq!(data(DataPart::Worktrees).name(), DATA_CHANGED);
        assert_eq!(remote_off().name(), REMOTE_CHANGED);
        assert!(data(DataPart::Providers).is_state());
    }

    #[test]
    fn the_thread_stops_when_the_queue_is_dropped() {
        let (sent_tx, sent_rx) = std_mpsc::channel::<String>();
        let queue = EventQueue::start(
            SMALL,
            move |outgoing| {
                let _ = sent_tx.send(label(outgoing));
                Ok(())
            },
            log_notice,
        );
        queue.push(state(1));
        drop(queue);
        // The thread sends what waits, then stops and drops its sender.
        let sent: Vec<String> = sent_rx.iter().collect();
        assert_eq!(sent, ["s1"]);
    }
}
