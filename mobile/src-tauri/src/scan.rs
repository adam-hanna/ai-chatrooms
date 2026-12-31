//! The state of a camera scan of the pairing code (`docs/design-phone.md`,
//! section 8.1; #613). `src/camera.rs` gives the plugin of each phone as a
//! [`Scanner`]; this file has no plugin, so the host tests run it with a
//! fake scanner.
//!
//! - One scan at a time. A second scan while one runs gets [`SCAN_RUNS`] at
//!   once. The native classes of the plugin keep one open call, and a second
//!   scan would replace it with no answer.
//! - The camera starts right after the answer to the permission question,
//!   when the caller says that it may (`answered`: the app is unlocked and
//!   in front). No return event is needed: iOS gives no event at the end of
//!   a system sheet (the camera question, Face ID, Control Center). With no
//!   scene manifest, tao 0.38.1 sends `Suspended` at "will resign active",
//!   `Resumed` only at "will enter foreground", and `Focused(true)` only
//!   when the window becomes key again. So a "going away" during the
//!   permission step does not end the scan; the caller decides at the
//!   answer, and [`Permission::asked`] tells it if the OS showed a question.
//! - A "going away" or a "leave" (Back) while the camera runs ends the scan
//!   with the plugin command `cancel`, but not in the first
//!   [`Limits::setup`] of the scan. The plugin gives no "started" event, and
//!   a `cancel` before its set-up ran can fail in the barcode plugin (iOS:
//!   the app can stop; Android before #647: the camera stayed open). The
//!   scan plugin of Android (`mobile/plugins/scan`) takes a `cancel` at any
//!   time, and the rule stays for both systems. A "leave" during the
//!   permission step ends the scan after the answer, with no camera.
//! - Each scan ends after [`Limits::scan`] from its call, also in the
//!   permission step (the camera covers the whole screen, and iOS shows no
//!   control to leave it).

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use aichatrooms_remote::client::BoxFuture;
use tokio::time::Instant;

use crate::phone::PhoneError;

/// The sentence when the phone has no permission to use the camera.
pub const NO_PERMISSION: &str = "AI Chatrooms has no permission to use the camera. Allow it in the settings of the phone, or type the code.";

/// The sentence when the scan ended with no code.
pub const NO_CODE: &str = "No code was read. Type the code that the computer shows.";

/// The sentence when the camera gave no answer to the permission question.
pub const NO_ANSWER: &str = "The camera did not answer. Type the code that the computer shows.";

/// The sentence for a second scan while one runs.
pub const SCAN_RUNS: &str =
    "A scan already runs. Wait until it ends, or type the code that the computer shows.";

/// The camera plugin gave an error.
#[derive(Debug)]
pub struct Failed;

/// The answer of the permission step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permission {
    /// The phone gives the permission.
    pub granted: bool,
    /// The OS showed the camera question: the permission was not decided
    /// before. When it was decided, the plugin answers at once and shows
    /// nothing.
    pub asked: bool,
}

/// The commands of the camera plugin.
pub trait Scanner: Send + Sync {
    /// Asks for the camera when the permission is not decided yet.
    fn permission(&self) -> BoxFuture<'_, Result<Permission, Failed>>;
    /// Reads one QR code over the whole screen. Gives its text.
    fn scan(&self) -> BoxFuture<'_, Result<String, Failed>>;
    /// Ends the open scan: the camera closes and `scan` gives an error.
    fn cancel(&self) -> BoxFuture<'_, ()>;
}

/// The times of a scan.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The longest scan, from its call.
    pub scan: Duration,
    /// No `cancel` before the scan has run this long.
    pub setup: Duration,
}

/// The times of the app.
pub const LIMITS: Limits = Limits {
    scan: Duration::from_secs(120),
    setup: Duration::from_secs(2),
};

#[derive(Default)]
struct Inner {
    run: Option<Run>,
    next: u64,
}

struct Run {
    id: u64,
    phase: Phase,
    /// A `cancel` went to the plugin for this scan.
    cancelled: bool,
}

enum Phase {
    /// The permission step. `left`: the user left the scan (Back).
    Asking { left: bool },
    /// The plugin got `scan` at this time.
    Started(Instant),
}

/// The scan of the app: at most one at a time.
#[derive(Default)]
pub struct ScanState {
    inner: Mutex<Inner>,
}

/// Ends the run of `id` when the scan ends, also when its future is dropped.
struct EndRun<'a> {
    state: &'a ScanState,
    id: u64,
}

impl Drop for EndRun<'_> {
    fn drop(&mut self) {
        let mut inner = self.state.lock();
        if inner.run.as_ref().is_some_and(|run| run.id == self.id) {
            inner.run = None;
        }
    }
}

impl ScanState {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for the camera, then reads one QR code. Gives its text.
    /// `answered` runs when the permission step gets its answer, with
    /// [`Permission::asked`], and tells if the camera may start (`false`
    /// when the app is locked or not in front).
    ///
    /// # Errors
    ///
    /// [`SCAN_RUNS`], no permission, no answer, or no code.
    pub async fn scan(
        &self,
        scanner: &dyn Scanner,
        limits: Limits,
        answered: &(dyn Fn(bool) -> bool + Sync),
    ) -> Result<String, PhoneError> {
        let deadline = Instant::now() + limits.scan;
        let id = {
            let mut inner = self.lock();
            if inner.run.is_some() {
                return Err(PhoneError::unavailable(SCAN_RUNS));
            }
            let id = inner.next;
            inner.next += 1;
            inner.run = Some(Run {
                id,
                phase: Phase::Asking { left: false },
                cancelled: false,
            });
            id
        };
        let _end = EndRun { state: self, id };
        let permission = match tokio::time::timeout_at(deadline, scanner.permission()).await {
            Ok(Ok(permission)) => permission,
            Ok(Err(Failed)) | Err(_) => return Err(PhoneError::unavailable(NO_ANSWER)),
        };
        // The app can lock or go away in the permission step: then no
        // camera.
        if !answered(permission.asked) {
            return Err(PhoneError::unavailable(NO_CODE));
        }
        if !permission.granted {
            return Err(PhoneError::invalid(NO_PERMISSION));
        }
        // The answer and the start in one hold: a "leave" sees the start, or
        // the start sees the "leave".
        {
            let mut inner = self.lock();
            let Some(run) = inner.run.as_mut().filter(|run| run.id == id) else {
                return Err(PhoneError::unavailable(NO_CODE));
            };
            if matches!(run.phase, Phase::Asking { left: true }) {
                return Err(PhoneError::unavailable(NO_CODE));
            }
            run.phase = Phase::Started(Instant::now());
        }
        match tokio::time::timeout_at(deadline, scanner.scan()).await {
            Ok(Ok(text)) => Ok(text),
            // Also a phone with no camera (the iOS simulator), a refusal and
            // a stop: the user types the code.
            Ok(Err(Failed)) => Err(PhoneError::unavailable(NO_CODE)),
            Err(_) => {
                self.cancel_after_setup(scanner, id, limits).await;
                Err(PhoneError::unavailable(NO_CODE))
            }
        }
    }

    /// The app goes away (`Suspended`). Gives the scan to end with
    /// [`Self::cancel_after_setup`]: only a scan whose camera started. In
    /// the permission step the "going away" is the question itself.
    pub fn going_away(&self) -> Option<u64> {
        self.lock().run.as_ref().and_then(|run| match run.phase {
            Phase::Started(_) => Some(run.id),
            Phase::Asking { .. } => None,
        })
    }

    /// The user left the scan (Back, or the pairing page closed), or the app
    /// locked. A scan in the permission step starts no camera. Gives the scan to end with
    /// [`Self::cancel_after_setup`] when its camera started.
    pub fn leave(&self) -> Option<u64> {
        let mut inner = self.lock();
        let run = inner.run.as_mut()?;
        match run.phase {
            Phase::Started(_) => Some(run.id),
            Phase::Asking { ref mut left } => {
                *left = true;
                None
            }
        }
    }

    /// Sends `cancel` for the scan `id`, after its set-up time, once: the
    /// time limit and a stop can both come, and the mark keeps it to one.
    pub async fn cancel_after_setup(&self, scanner: &dyn Scanner, id: u64, limits: Limits) {
        let started = self.lock().run.as_ref().and_then(|run| match run.phase {
            Phase::Started(at) if run.id == id => Some(at),
            _ => None,
        });
        let Some(started) = started else {
            return;
        };
        tokio::time::sleep_until(started + limits.setup).await;
        let send = {
            let mut inner = self.lock();
            match inner.run.as_mut() {
                Some(run) if run.id == id && !run.cancelled => {
                    run.cancelled = true;
                    true
                }
                _ => false,
            }
        };
        if send {
            scanner.cancel().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use tokio::sync::{Notify, oneshot};

    use super::*;

    const TEST_LIMITS: Limits = Limits {
        scan: Duration::from_secs(120),
        setup: Duration::from_secs(2),
    };

    /// The app is not locked at the answer.
    fn unlocked(_asked: bool) -> bool {
        true
    }

    /// A camera with a permission answer and a scan that the test ends.
    #[derive(Default)]
    struct FakeScanner {
        answer: Mutex<Option<oneshot::Receiver<bool>>>,
        /// The scan does not end at a `cancel`.
        deaf: AtomicBool,
        scans: AtomicUsize,
        cancels: AtomicUsize,
        cancelled: Notify,
    }

    impl FakeScanner {
        /// The permission waits for the returned sender.
        fn held() -> (Arc<Self>, oneshot::Sender<bool>) {
            let (tx, rx) = oneshot::channel();
            let scanner = Self {
                answer: Mutex::new(Some(rx)),
                ..Self::default()
            };
            (Arc::new(scanner), tx)
        }

        fn scans(&self) -> usize {
            self.scans.load(Ordering::SeqCst)
        }

        fn cancels(&self) -> usize {
            self.cancels.load(Ordering::SeqCst)
        }
    }

    impl Scanner for FakeScanner {
        /// [`FakeScanner::held`] asks the question; the default is a
        /// permission that was given before (no question).
        fn permission(&self) -> BoxFuture<'_, Result<Permission, Failed>> {
            let answer = self.answer.lock().unwrap().take();
            Box::pin(async move {
                match answer {
                    // A dropped sender: a question that never gets an answer.
                    Some(answer) => match answer.await {
                        Ok(granted) => Ok(Permission {
                            granted,
                            asked: true,
                        }),
                        Err(_) => std::future::pending().await,
                    },
                    None => Ok(Permission {
                        granted: true,
                        asked: false,
                    }),
                }
            })
        }

        /// Runs until a `cancel`, as the plugin does with no code in view.
        fn scan(&self) -> BoxFuture<'_, Result<String, Failed>> {
            self.scans.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                loop {
                    self.cancelled.notified().await;
                    if !self.deaf.load(Ordering::SeqCst) {
                        return Err(Failed);
                    }
                }
            })
        }

        fn cancel(&self) -> BoxFuture<'_, ()> {
            self.cancels.fetch_add(1, Ordering::SeqCst);
            self.cancelled.notify_waiters();
            Box::pin(async {})
        }
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn spawn_scan(
        state: &Arc<ScanState>,
        scanner: &Arc<FakeScanner>,
    ) -> tokio::task::JoinHandle<Result<String, PhoneError>> {
        let (state, scanner) = (state.clone(), scanner.clone());
        tokio::spawn(async move { state.scan(&*scanner, TEST_LIMITS, &unlocked).await })
    }

    /// The `Suspended` of the app, as `camera::going_away` does it.
    async fn going_away(state: &ScanState, scanner: &FakeScanner) {
        if let Some(id) = state.going_away() {
            state.cancel_after_setup(scanner, id, TEST_LIMITS).await;
        }
    }

    /// Review of PR #643, P3-1: a second scan while one runs gets an answer
    /// at once, with the way to the typed code, and the first scan keeps
    /// the camera and its stop.
    #[tokio::test(start_paused = true)]
    async fn a_second_scan_while_one_runs_gets_an_answer_at_once() {
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        let first = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(scanner.scans(), 1);
        let second = state
            .scan(&*scanner, TEST_LIMITS, &unlocked)
            .await
            .unwrap_err();
        assert_eq!(second.message, SCAN_RUNS);
        assert!(second.message.contains("type the code"));
        assert_eq!(
            scanner.scans(),
            1,
            "the second scan does not reach the camera"
        );
        going_away(&state, &scanner).await;
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(first.await.unwrap().unwrap_err().message, NO_CODE);
        // Then a new scan can run.
        let third = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(scanner.scans(), 2);
        third.abort();
    }

    /// Verify round 2 of PR #643, P1: the camera question of iOS gives
    /// `Suspended`, and no return event may come after it. The answer
    /// starts the camera with no return event. A Face ID prompt before the
    /// scan (a "going away" with no scan and no return) changes nothing.
    #[tokio::test(start_paused = true)]
    async fn the_answer_starts_the_camera_with_no_return_event() {
        let state = Arc::new(ScanState::default());
        let (scanner, answer) = FakeScanner::held();
        let answers = Arc::new(AtomicUsize::new(0));
        let (task_state, task_scanner, task_answers) =
            (state.clone(), scanner.clone(), answers.clone());
        let scan = tokio::spawn(async move {
            let answered = |asked: bool| {
                assert!(asked, "the question showed");
                task_answers.fetch_add(1, Ordering::SeqCst);
                true
            };
            task_state
                .scan(&*task_scanner, TEST_LIMITS, &answered)
                .await
        });
        settle().await;
        going_away(&state, &scanner).await;
        answer.send(true).unwrap();
        settle().await;
        assert_eq!(scanner.scans(), 1, "the camera starts after the answer");
        assert_eq!(scanner.cancels(), 0);
        assert_eq!(answers.load(Ordering::SeqCst), 1, "the answer is told");
        going_away(&state, &scanner).await;
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);

        // The Face ID prompt of the app lock, then a scan: no return event.
        let state = Arc::new(ScanState::default());
        going_away(&state, &FakeScanner::default()).await;
        let scanner = Arc::new(FakeScanner::default());
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(
            scanner.scans(),
            1,
            "the camera starts after a Face ID prompt"
        );
        scan.abort();
    }

    /// Verify round 2, P3-3: "Back" ends the scan. In the permission step
    /// no camera starts after the answer; with the camera on, `cancel` goes
    /// after the set-up time.
    #[tokio::test(start_paused = true)]
    async fn back_ends_the_scan_in_each_step() {
        let state = Arc::new(ScanState::default());
        let (scanner, answer) = FakeScanner::held();
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(state.leave(), None);
        answer.send(true).unwrap();
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        assert_eq!(scanner.scans(), 0, "no camera after Back");

        let scanner = Arc::new(FakeScanner::default());
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        let id = state.leave().expect("the camera runs");
        state.cancel_after_setup(&*scanner, id, TEST_LIMITS).await;
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        // Then a new scan reaches the camera at once.
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(scanner.scans(), 2);
        scan.abort();
    }

    /// Verify round 3 of PR #643, P3-1: the app locks while the question
    /// shows, so the answer starts no camera (`Phone::scan_code` then gives
    /// the lock text). A lock while the camera runs ends the scan (`app.rs`
    /// calls [`ScanState::leave`] at each lock).
    #[tokio::test(start_paused = true)]
    async fn a_lock_stops_the_camera_in_each_step() {
        let state = Arc::new(ScanState::default());
        let (scanner, answer) = FakeScanner::held();
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let scan = tokio::spawn(async move {
            let locked = |_asked: bool| false;
            task_state.scan(&*task_scanner, TEST_LIMITS, &locked).await
        });
        settle().await;
        answer.send(true).unwrap();
        let ended = scan.await.unwrap().unwrap_err();
        assert_eq!(ended.message, NO_CODE);
        assert_eq!(scanner.scans(), 0, "no camera over the lock screen");

        let scanner = Arc::new(FakeScanner::default());
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(scanner.scans(), 1);
        let id = state.leave().expect("the camera runs");
        state.cancel_after_setup(&*scanner, id, TEST_LIMITS).await;
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
    }

    /// Verify round 3 of PR #643, P0: "Don't allow" is an answer as "Allow"
    /// is, so it also applies the return rule of the lock (`answered`).
    #[tokio::test(start_paused = true)]
    async fn a_refusal_is_an_answer_too() {
        let state = ScanState::default();
        let answers = AtomicUsize::new(0);
        let answered = |asked: bool| {
            assert!(asked, "the question showed");
            answers.fetch_add(1, Ordering::SeqCst);
            true
        };
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let refused = state
            .scan(&*scanner, TEST_LIMITS, &answered)
            .await
            .unwrap_err();
        assert_eq!(refused.message, NO_PERMISSION);
        assert_eq!(answers.load(Ordering::SeqCst), 1);
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let locked = state
            .scan(&*scanner, TEST_LIMITS, &|_| false)
            .await
            .unwrap_err();
        assert_eq!(locked.message, NO_CODE);
        assert_eq!(scanner.scans(), 0);
    }

    /// Review of PR #643, P3-2: a stop right after the start of the camera
    /// sends `cancel` only after the set-up time of the scan.
    #[tokio::test(start_paused = true)]
    async fn a_stop_in_the_first_moments_waits_for_the_set_up() {
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        let scan = spawn_scan(&state, &scanner);
        settle().await;
        assert_eq!(scanner.scans(), 1);
        let (stop_state, stop_scanner) = (state.clone(), scanner.clone());
        let stop = tokio::spawn(async move { going_away(&stop_state, &stop_scanner).await });
        settle().await;
        tokio::time::advance(TEST_LIMITS.setup - Duration::from_millis(10)).await;
        settle().await;
        assert_eq!(scanner.cancels(), 0, "no cancel in the set-up time");
        tokio::time::advance(Duration::from_millis(20)).await;
        stop.await.unwrap();
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        // A stop after the end sends nothing.
        going_away(&state, &scanner).await;
        assert_eq!(scanner.cancels(), 1);
    }

    /// Verify round 2, P3-4: the time limit and a stop of the same scan send
    /// one `cancel` (a plugin that does not end the scan at the first one).
    #[tokio::test(start_paused = true)]
    async fn the_time_limit_and_a_stop_send_one_cancel() {
        let limits = Limits {
            scan: Duration::from_secs(3),
            setup: Duration::from_secs(2),
        };
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        scanner.deaf.store(true, Ordering::SeqCst);
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let scan =
            tokio::spawn(async move { task_state.scan(&*task_scanner, limits, &unlocked).await });
        settle().await;
        let id = state.going_away().expect("the camera runs");
        let (stop_state, stop_scanner) = (state.clone(), scanner.clone());
        let stop = tokio::spawn(async move {
            stop_state
                .cancel_after_setup(&*stop_scanner, id, limits)
                .await;
        });
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        stop.await.unwrap();
        assert_eq!(scanner.cancels(), 1);
    }

    /// Verify round 2, P3-2: the time limit also covers the permission
    /// step, so a question with no answer does not block the next scan. A
    /// no as the answer starts no camera.
    #[tokio::test(start_paused = true)]
    async fn the_time_limit_covers_the_question_and_a_refusal_ends_the_scan() {
        let state = Arc::new(ScanState::default());
        let (scanner, answer) = FakeScanner::held();
        drop(answer);
        let ended = tokio::time::timeout(
            TEST_LIMITS.scan * 2,
            state.scan(&*scanner, TEST_LIMITS, &unlocked),
        )
        .await
        .expect("the time limit ends the question")
        .unwrap_err();
        assert_eq!(ended.message, NO_ANSWER);
        let next = FakeScanner::default();
        let ended = state.scan(&next, TEST_LIMITS, &unlocked).await.unwrap_err();
        assert_eq!(ended.message, NO_CODE, "the next scan reaches the camera");
        assert_eq!(
            (next.scans(), next.cancels()),
            (1, 1),
            "the time limit ends it"
        );
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let refused = state
            .scan(&*scanner, TEST_LIMITS, &unlocked)
            .await
            .unwrap_err();
        assert_eq!(refused.message, NO_PERMISSION);
        assert_eq!(scanner.scans(), 0);
    }
}
