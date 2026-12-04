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

use std::sync::{Mutex, PoisonError};

use tauri::{AppHandle, Emitter, Runtime};

use crate::commands::AppInfo;
use crate::error::Result;
use crate::model::{ActivityEvent, MemberView, MessageView, ProviderStatus, RoomSummary};

// The event names. One on each line, in alphabetical order of the name.

/// Sent once, when the startup of the core is complete. The payload is [`AppInfo`].
pub const CORE_READY: &str = "core://ready";
/// A driver event of a turn. The payload is [`ActivityEvent`].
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

/// The sink of the app: it sends each event to the webview.
///
/// Stub of wave 0 (#56). Issue #69 writes `emit` with `AppHandle::emit`.
pub struct TauriSink<R: Runtime> {
    #[allow(dead_code, reason = "Issue #69 sends the events.")]
    app: AppHandle<R>,
}

impl<R: Runtime> TauriSink<R> {
    /// A sink that sends to the windows of `app`.
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: Runtime> EventSink for TauriSink<R> {
    fn emit(&self, event: UiEvent) {
        tracing::warn!(
            event = event.name(),
            "the Tauri event sink is not implemented (issue #69); the event is dropped"
        );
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
}
