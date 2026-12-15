//! The notifier (`docs/design-m4.md`, section 10): an [`EventSink`] that
//! wraps the sink of the core. It passes each event on, unchanged and in
//! the same order, then gives the [`Signal`] of the event to its own task.
//!
//! `emit` never waits: it only puts the small signal in a bounded queue
//! (`try_send`). When the queue is full, the signal is lost and the log
//! says so; the event itself still goes to the wrapped sink. Thus the
//! order, the lanes and the resync rules of the wrapped sink do not
//! change, and a slow store or desktop never stops the hub or an actor.
//!
//! The task applies [`decide`], merges the drafts for [`WINDOW`], and at
//! the end of a window reads the settings and the names from the store,
//! checks the focus of the main window and sends the notice. A failed read
//! or send gives no notice and a log line, never an error of the sink.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::desktop::{Desktop, Permission};
use super::rules::{Merged, Pending, Rules, Signal, WINDOW, decide, named_member, text};
use super::{Notices, NotifyError};
use crate::events::{EventSink, UiEvent};
use crate::store::Store;

/// The text of the test notice (section 10).
pub const TEST_TEXT: &str = "Notifications work";

/// The limits of a [`Notifier`]. The app uses the default; a test can
/// make the merge window short.
#[derive(Debug, Clone, Copy)]
pub struct NotifierOptions {
    /// The merge window of one room and kind. The app: [`WINDOW`] (10 s).
    pub window: Duration,
    /// At most this many notices in each `window`, over all rooms and
    /// kinds. A window over the limit waits, and merges with later drafts.
    pub max_per_window: usize,
    /// The places in the queue of the signals.
    pub capacity: usize,
    /// The time limit of one desktop call or one store read.
    pub call_limit: Duration,
    /// The time limit of the first read of the rooms and members.
    pub seed_limit: Duration,
    /// How long one focus check stays valid for the drafts.
    pub focus_cache: Duration,
}

impl Default for NotifierOptions {
    fn default() -> Self {
        Self {
            window: WINDOW,
            max_per_window: 4,
            capacity: 1024,
            call_limit: Duration::from_secs(5),
            seed_limit: Duration::from_secs(5),
            focus_cache: Duration::from_secs(1),
        }
    }
}

/// The desktop and the permission state, shared by the task and the test
/// notice.
struct Shared {
    desktop: Arc<dyn Desktop>,
    call_limit: Duration,
    /// The permission request of this run is done.
    asked: AtomicBool,
    /// The log has the line of a denied permission.
    denied_logged: AtomicBool,
}

impl Shared {
    /// Runs one desktop call in a blocking task, with the time limit.
    async fn call<T, F>(&self, what: &'static str, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Desktop) -> Result<T, String> + Send + 'static,
    {
        let desktop = Arc::clone(&self.desktop);
        let task = tokio::task::spawn_blocking(move || f(desktop.as_ref()));
        match tokio::time::timeout(self.call_limit, task).await {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => Err(format!("the desktop call {what} stopped: {error}")),
            Err(_) => Err(format!("the desktop call {what} did not end in time")),
        }
    }

    async fn is_focused(&self) -> bool {
        match self.call("is_focused", |d| Ok(d.is_focused())).await {
            Ok(focused) => focused,
            Err(error) => {
                tracing::debug!(%error, "cannot read the focus of the main window");
                false
            }
        }
    }

    /// The permission of the OS. It asks at most one time in each run: at
    /// the first notice or at the first test notice (section 10).
    async fn permission(&self) -> Result<Permission, String> {
        let now = self.call("permission", |d| d.permission()).await?;
        if now != Permission::Ask || self.asked.swap(true, Ordering::SeqCst) {
            return Ok(now);
        }
        self.call("request_permission", |d| d.request_permission())
            .await
    }

    async fn show(&self, text: String) -> Result<(), String> {
        self.call("show", move |d| d.show(&text)).await
    }

    async fn send_test(&self) -> Result<(), NotifyError> {
        match self.permission().await.map_err(NotifyError::Desktop)? {
            Permission::Granted => {}
            Permission::Denied | Permission::Ask => {
                return Err(NotifyError::Desktop(
                    "the OS does not permit notifications from the app. \
                     Turn them on in the notification settings of the OS"
                        .to_owned(),
                ));
            }
        }
        self.show(TEST_TEXT.to_owned())
            .await
            .map_err(NotifyError::Desktop)
    }
}

/// The notifier: an [`EventSink`] and the [`Notices`] of the core.
pub struct Notifier {
    inner: Arc<dyn EventSink>,
    signals: mpsc::Sender<Signal>,
    lost: AtomicU64,
    shared: Arc<Shared>,
}

impl Notifier {
    /// Wraps `inner`. It reads the state of each room and member from
    /// `store` (at most `options.seed_limit`), so that the state of the
    /// last run gives no notice again, then starts the task of the
    /// notifier. The task ends when the notifier is dropped; the core also
    /// aborts it with its other tasks.
    ///
    /// Call it after the recovery of the startup and before the hub starts,
    /// so that no change of a room comes between the read and the first
    /// event.
    pub async fn start(
        inner: Arc<dyn EventSink>,
        store: Store,
        desktop: Arc<dyn Desktop>,
        options: NotifierOptions,
    ) -> (Arc<Self>, JoinHandle<()>) {
        let rules = match tokio::time::timeout(options.seed_limit, seed(&store)).await {
            Ok(Ok(rules)) => rules,
            Ok(Err(error)) => {
                tracing::warn!(%error, "the notifier cannot read the rooms; it starts with no state");
                Rules::new()
            }
            Err(_) => {
                tracing::warn!(
                    "the notifier did not read the rooms in time; it starts with no state"
                );
                Rules::new()
            }
        };
        let (signals, rx) = mpsc::channel(options.capacity.max(1));
        let shared = Arc::new(Shared {
            desktop,
            call_limit: options.call_limit,
            asked: AtomicBool::new(false),
            denied_logged: AtomicBool::new(false),
        });
        let task = tokio::spawn(run(rx, rules, store, Arc::clone(&shared), options));
        let notifier = Arc::new(Self {
            inner,
            signals,
            lost: AtomicU64::new(0),
            shared,
        });
        (notifier, task)
    }

    /// The count of signals that the full queue lost.
    pub fn lost(&self) -> u64 {
        self.lost.load(Ordering::Relaxed)
    }
}

impl EventSink for Notifier {
    fn emit(&self, event: UiEvent) {
        let signal = Signal::from_event(&event);
        self.inner.emit(event);
        let Some(signal) = signal else {
            return;
        };
        // A closed queue: the task ended (the core stops). No notice then.
        if let Err(mpsc::error::TrySendError::Full(_)) = self.signals.try_send(signal) {
            let lost = self.lost.fetch_add(1, Ordering::Relaxed) + 1;
            if lost == 1 {
                tracing::warn!(
                    "the notifier does not take the events fast enough; some notices are lost"
                );
            } else {
                tracing::debug!(lost, "the notifier lost a signal");
            }
        }
    }
}

#[async_trait]
impl Notices for Notifier {
    async fn send_test(&self) -> Result<(), NotifyError> {
        self.shared.send_test().await
    }
}

/// Reads the quiet flag of each room and the state and route of each
/// member.
async fn seed(store: &Store) -> Result<Rules, crate::store::StoreError> {
    let mut rules = Rules::new();
    for room in store.rooms().await? {
        rules.seed_room(&room);
        for member in store.members(&room.id).await? {
            rules.seed_member(&member);
        }
    }
    Ok(rules)
}

/// The focus check of the drafts, valid for a short time.
struct FocusCache {
    valid: Duration,
    last: Option<(Instant, bool)>,
}

impl FocusCache {
    async fn is_focused(&mut self, shared: &Shared) -> bool {
        let now = Instant::now();
        if let Some((at, focused)) = self.last
            && now.duration_since(at) < self.valid
        {
            return focused;
        }
        let focused = shared.is_focused().await;
        self.last = Some((Instant::now(), focused));
        focused
    }
}

/// The task of the notifier.
async fn run(
    mut rx: mpsc::Receiver<Signal>,
    mut rules: Rules,
    store: Store,
    shared: Arc<Shared>,
    options: NotifierOptions,
) {
    let mut pending = Pending::new(options.window);
    let mut sent: VecDeque<Instant> = VecDeque::new();
    let mut focus = FocusCache {
        valid: options.focus_cache,
        last: None,
    };
    loop {
        let due = pending.next_due();
        let wait = async move {
            match due {
                Some(due) => tokio::time::sleep_until(due).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            signal = rx.recv() => {
                let Some(signal) = signal else {
                    return;
                };
                if let Signal::RoomDeleted { room } = &signal {
                    pending.drop_room(room);
                }
                let Some(draft) = decide(&mut rules, &signal) else {
                    continue;
                };
                // The window is in front: the badges of the UI show the
                // same fact (section 10).
                if focus.is_focused(&shared).await {
                    tracing::debug!(kind = ?draft.kind, "no notice: the main window has the focus");
                    continue;
                }
                pending.add(draft, Instant::now());
            }
            () = wait => {
                flush(&mut pending, &mut sent, &store, &shared, &options).await;
            }
        }
    }
}

/// Sends each merged notice whose window ended, within the limit of
/// `options.max_per_window`.
async fn flush(
    pending: &mut Pending,
    sent: &mut VecDeque<Instant>,
    store: &Store,
    shared: &Shared,
    options: &NotifierOptions,
) {
    let now = Instant::now();
    for merged in pending.take_due(now) {
        while sent
            .front()
            .is_some_and(|at| now.duration_since(*at) >= options.window)
        {
            sent.pop_front();
        }
        if sent.len() >= options.max_per_window.max(1) {
            let later = sent.front().map_or(now, |at| *at + options.window);
            tracing::debug!(kind = ?merged.kind, "the notice waits: too many notices in the window");
            pending.defer(merged, later);
            continue;
        }
        if send_one(&merged, store, shared, options).await {
            sent.push_back(now);
        }
    }
}

/// Reads the settings and the names, checks the focus and the permission,
/// and sends one notice. `true` when the desktop took it.
async fn send_one(
    merged: &Merged,
    store: &Store,
    shared: &Shared,
    options: &NotifierOptions,
) -> bool {
    let limit = options.call_limit;
    let kind = merged.kind;
    let settings = match tokio::time::timeout(limit, store.notification_settings()).await {
        Ok(Ok(settings)) => settings,
        Ok(Err(error)) => {
            tracing::warn!(%error, ?kind, "no notice: cannot read the notification settings");
            return false;
        }
        Err(_) => {
            tracing::warn!(
                ?kind,
                "no notice: the read of the notification settings did not end in time"
            );
            return false;
        }
    };
    if !kind.enabled(&settings) {
        return false;
    }
    // The names come from the store at the send: a room or member that is
    // gone (a delete) gives no notice.
    let room = match tokio::time::timeout(limit, store.room(&merged.room)).await {
        Ok(Ok(Some(room))) => room,
        Ok(Ok(None)) => {
            tracing::debug!(room = %merged.room, ?kind, "no notice: the room is gone");
            return false;
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, ?kind, "no notice: cannot read the room");
            return false;
        }
        Err(_) => {
            tracing::warn!(?kind, "no notice: the read of the room did not end in time");
            return false;
        }
    };
    let agent = match named_member(merged) {
        None => None,
        Some(id) => match tokio::time::timeout(limit, store.member(id)).await {
            Ok(Ok(Some(member))) if member.room_id == room.id => Some(member.name),
            Ok(Ok(_)) => {
                tracing::debug!(member = %id, ?kind, "no notice: the member is gone");
                return false;
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, ?kind, "no notice: cannot read the member");
                return false;
            }
            Err(_) => {
                tracing::warn!(
                    ?kind,
                    "no notice: the read of the member did not end in time"
                );
                return false;
            }
        },
    };
    if shared.is_focused().await {
        tracing::debug!(?kind, "no notice: the main window has the focus");
        return false;
    }
    match shared.permission().await {
        Ok(Permission::Granted) => {}
        Ok(Permission::Denied | Permission::Ask) => {
            if !shared.denied_logged.swap(true, Ordering::SeqCst) {
                tracing::info!("the OS does not permit notifications from the app; no notice goes");
            }
            return false;
        }
        Err(error) => {
            tracing::warn!(%error, "no notice: cannot read the notification permission");
            return false;
        }
    }
    let body = text(merged, &room.name, agent.as_deref());
    match shared.show(body).await {
        Ok(()) => {
            tracing::debug!(room = %merged.room, ?kind, count = merged.count, "notice sent");
            true
        }
        Err(error) => {
            tracing::warn!(%error, ?kind, "the desktop did not take the notice");
            false
        }
    }
}
