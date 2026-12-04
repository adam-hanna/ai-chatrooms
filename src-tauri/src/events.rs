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
//! The core sends each event except `core://ready` through [`EventSink`]. The
//! hub, the supervisor and `cli_env` hold an `Arc<dyn EventSink>`. The app gives
//! them a [`TauriSink`]. Tests give them a [`RecordingSink`].

use std::marker::PhantomData;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Mutex, PoisonError};
use std::thread;

use tauri::{AppHandle, Emitter, Runtime};

use crate::commands::AppInfo;
use crate::error::Result;
use crate::model::{ActivityEvent, MemberView, MessageView, ProviderStatus, RoomSummary};

// The event names. One on each line, in alphabetical order of the name.

/// Sent once, when the startup of the core is complete. The payload is [`AppInfo`].
pub const CORE_READY: &str = "core://ready";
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
/// A room is made or its state changed. The payload is [`RoomSummary`].
pub const ROOM_CHANGED: &str = "room://changed";

/// Sends the [`CORE_READY`] event to all windows.
///
/// # Errors
///
/// Returns an error when Tauri cannot send the event.
pub fn emit_core_ready<R: Runtime>(app: &AppHandle<R>, info: &AppInfo) -> Result<()> {
    app.emit(CORE_READY, info)?;
    Ok(())
}

/// An event of the core for the UI, except `core://ready`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEvent {
    RoomChanged(RoomSummary),
    MemberChanged(MemberView),
    MessageAppended(MessageView),
    Activity(ActivityEvent),
    ProvidersChanged(Vec<ProviderStatus>),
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
        }
    }
}

/// Sends events to the UI. `emit` never waits and never fails: a slow or
/// closed webview drops nothing in the core, because the UI reads the state
/// again with a command when it sees a gap (design 8.3).
pub trait EventSink: Send + Sync {
    fn emit(&self, event: UiEvent);
}

/// The most events that wait in the queue of a [`TauriSink`]. When the queue
/// is full, `emit` drops the event.
const QUEUE_CAPACITY: usize = 1024;

/// The sink of the app: it sends each event to the webview.
///
/// `AppHandle::emit` can wait until the main thread runs the script of the
/// event. The hub and the member actors must never wait for the webview, so
/// `emit` only puts the event in a bounded queue, and one thread of the sink
/// sends the events in the order of `emit`. Thus the events of one room, and
/// of all rooms, reach the webview in the order in which the core sent them.
///
/// When the queue is full, `emit` drops the event and logs a warning. When
/// Tauri cannot send an event, or panics, the thread logs a warning and sends
/// the next event. The UI reads the state again with a command when it sees a
/// gap (`docs/design.md`, section 8.3). The log holds the event name, never
/// the payload.
pub struct TauriSink<R: Runtime> {
    queue: EventQueue,
    runtime: PhantomData<fn() -> R>,
}

impl<R: Runtime> TauriSink<R> {
    /// A sink that sends to the windows of `app`. It starts the thread of the
    /// sink. The thread stops when the sink is dropped.
    pub fn new(app: AppHandle<R>) -> Self {
        let queue = EventQueue::start(QUEUE_CAPACITY, move |event| {
            send_to_webview(&app, event).map_err(|error| error.to_string())
        });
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

/// Sends one event with its name and its typed payload to all windows.
fn send_to_webview<R: Runtime>(app: &AppHandle<R>, event: &UiEvent) -> tauri::Result<()> {
    let name = event.name();
    match event {
        UiEvent::RoomChanged(room) => app.emit(name, room),
        UiEvent::MemberChanged(member) => app.emit(name, member),
        UiEvent::MessageAppended(message) => app.emit(name, message),
        UiEvent::Activity(activity) => app.emit(name, activity),
        UiEvent::ProvidersChanged(providers) => app.emit(name, providers),
    }
}

/// Tells if a count is 1, 2, 4, 8 and so on. A repeated failure then gives
/// few log lines.
fn log_this_count(count: u64) -> bool {
    count.is_power_of_two()
}

/// A bounded queue of events and the one thread that sends them.
struct EventQueue {
    /// `None` when the thread did not start.
    tx: Option<SyncSender<UiEvent>>,
    /// The count of events that `push` dropped.
    dropped: AtomicU64,
}

impl EventQueue {
    /// Starts the thread. `send` sends one event. It can wait, fail or panic:
    /// the thread logs it and sends the next event.
    fn start<F>(capacity: usize, mut send: F) -> Self
    where
        F: FnMut(&UiEvent) -> std::result::Result<(), String> + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel::<UiEvent>(capacity);
        let worker = move || {
            let mut failures: u64 = 0;
            // The loop ends when the queue is dropped.
            for event in rx {
                let name = event.name();
                let result = panic::catch_unwind(AssertUnwindSafe(|| send(&event)));
                let error = match result {
                    Ok(Ok(())) => continue,
                    Ok(Err(error)) => error,
                    Err(_) => "the send panicked".to_owned(),
                };
                failures += 1;
                if log_this_count(failures) {
                    tracing::warn!(event = name, %error, failures, "cannot send an event to the webview");
                } else {
                    tracing::debug!(event = name, %error, failures, "cannot send an event to the webview");
                }
            }
        };
        let tx = match thread::Builder::new()
            .name("ui-events".to_owned())
            .spawn(worker)
        {
            Ok(_) => Some(tx),
            Err(error) => {
                tracing::error!(%error, "cannot start the thread of the UI events; the UI gets no event");
                None
            }
        };
        Self {
            tx,
            dropped: AtomicU64::new(0),
        }
    }

    /// Puts the event in the queue. It never waits.
    fn push(&self, event: UiEvent) {
        let name = event.name();
        let full = match &self.tx {
            Some(tx) => match tx.try_send(event) {
                Ok(()) => return,
                Err(TrySendError::Full(_)) => true,
                Err(TrySendError::Disconnected(_)) => false,
            },
            None => false,
        };
        let dropped = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        if log_this_count(dropped) {
            tracing::warn!(
                event = name,
                full,
                dropped,
                "an event for the webview is dropped"
            );
        } else {
            tracing::debug!(
                event = name,
                full,
                dropped,
                "an event for the webview is dropped"
            );
        }
    }

    /// The count of events that `push` dropped.
    #[cfg(test)]
    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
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

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<UiEvent>> {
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
    use std::sync::Arc;
    use std::sync::mpsc as std_mpsc;
    use std::time::Duration;

    use super::*;
    use crate::model::{CredentialState, ProviderId, ProviderInstall, RoomId, RoomState};

    fn room() -> RoomSummary {
        RoomSummary {
            id: RoomId::from("r"),
            name: "n".into(),
            brief: String::new(),
            repo_path: None,
            state: RoomState::Running,
            last_seq: 0,
            created_at: 0,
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
        }]));
        let names: Vec<&str> = sink.events().iter().map(UiEvent::name).collect();
        assert_eq!(names, [ROOM_CHANGED, PROVIDERS_CHANGED]);
        assert_eq!(sink.take().len(), 2);
        assert!(sink.events().is_empty());
    }

    fn room_with_seq(seq: i64) -> UiEvent {
        UiEvent::RoomChanged(RoomSummary {
            last_seq: seq,
            ..room()
        })
    }

    fn seq_of(event: &UiEvent) -> i64 {
        match event {
            UiEvent::RoomChanged(room) => room.last_seq,
            other => panic!("unexpected event {}", other.name()),
        }
    }

    const LIMIT: Duration = Duration::from_secs(10);

    #[test]
    fn the_queue_sends_each_event_in_the_order_of_push() {
        let (sent_tx, sent_rx) = std_mpsc::channel();
        let queue = EventQueue::start(64, move |event| {
            sent_tx.send(seq_of(event)).unwrap();
            Ok(())
        });
        for seq in 0..50 {
            queue.push(room_with_seq(seq));
        }
        let sent: Vec<i64> = (0..50)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(sent, (0..50).collect::<Vec<_>>());
        assert_eq!(queue.dropped(), 0);
    }

    #[test]
    fn a_send_that_waits_does_not_block_push_and_a_full_queue_drops() {
        let (inside_tx, inside_rx) = std_mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std_mpsc::channel::<()>();
        let (sent_tx, sent_rx) = std_mpsc::channel();
        let queue = EventQueue::start(4, move |event| {
            if seq_of(event) == 0 {
                // The first send waits until the test opens the gate.
                inside_tx.send(()).unwrap();
                gate_rx.recv().unwrap();
            }
            sent_tx.send(seq_of(event)).unwrap();
            Ok(())
        });
        queue.push(room_with_seq(0));
        inside_rx.recv_timeout(LIMIT).unwrap();
        // The thread waits in the send of event 0. Four events fill the
        // queue, and the next three are dropped. No push waits.
        for seq in 1..8 {
            queue.push(room_with_seq(seq));
        }
        assert_eq!(queue.dropped(), 3);
        gate_tx.send(()).unwrap();
        let sent: Vec<i64> = (0..5)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(sent, [0, 1, 2, 3, 4]);
    }

    #[test]
    fn a_failed_or_panicked_send_does_not_stop_the_thread() {
        let (sent_tx, sent_rx) = std_mpsc::channel();
        let queue = EventQueue::start(8, move |event| match seq_of(event) {
            0 => Err("the webview is closed".to_owned()),
            1 => panic!("a send panicked"),
            seq => {
                sent_tx.send(seq).unwrap();
                Ok(())
            }
        });
        for seq in 0..4 {
            queue.push(room_with_seq(seq));
        }
        let sent: Vec<i64> = (0..2)
            .map(|_| sent_rx.recv_timeout(LIMIT).unwrap())
            .collect();
        assert_eq!(sent, [2, 3]);
    }

    #[test]
    fn the_log_counts_are_powers_of_two() {
        let logged: Vec<u64> = (1..=20).filter(|&count| log_this_count(count)).collect();
        assert_eq!(logged, [1, 2, 4, 8, 16]);
    }
}
