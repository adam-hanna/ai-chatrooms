//! The state of a camera scan of the pairing code (`docs/design-phone.md`,
//! section 8.1; #613). `src/camera.rs` gives the plugin of each phone as a
//! [`Scanner`]; this file has no plugin, so the host tests run it with a
//! fake scanner.
//!
//! - One scan at a time. A second scan while one runs gets [`SCAN_RUNS`] at
//!   once. The native classes of the plugin keep one open call, and a second
//!   scan would replace it with no answer.
//! - The camera starts only while the app shows. A system question (the
//!   camera question of the phone) also takes the app out of the front, so
//!   a stop during the question does not end the scan: the scan waits until
//!   the app shows again, and starts then. A stop after the answer and
//!   before the start thus also holds the start.
//! - A stop while the camera runs ends the scan with the plugin command
//!   `cancel`, but not in the first [`Limits::setup`] of the scan. The plugin
//!   gives no "started" event, and a `cancel` before its set-up ran can fail
//!   in the plugin (Android: the camera stays open; iOS: the app can stop).
//!   So the stop waits until the scan has run that long.
//! - Each scan ends after [`Limits::scan`] from its call (the camera covers
//!   the whole screen, and iOS shows no control to leave it).

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use aichatrooms_remote::client::BoxFuture;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::phone::PhoneError;

/// The sentence when the phone has no permission to use the camera.
pub const NO_PERMISSION: &str = "AI Chatrooms has no permission to use the camera. Allow it in the settings of the phone, or type the code.";

/// The sentence when the scan ended with no code.
pub const NO_CODE: &str = "No code was read. Type the code that the computer shows.";

/// The sentence when the camera gave no answer to the permission question.
pub const NO_ANSWER: &str = "The camera did not answer.";

/// The sentence for a second scan while one runs.
pub const SCAN_RUNS: &str = "A scan already runs.";

/// The camera plugin gave an error.
#[derive(Debug)]
pub struct Failed;

/// The commands of the camera plugin.
pub trait Scanner: Send + Sync {
    /// Asks for the camera: `true` when the phone gives the permission.
    fn permission(&self) -> BoxFuture<'_, Result<bool, Failed>>;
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
    /// When the plugin got `scan`.
    started: Option<Instant>,
    /// A `cancel` went to the plugin for this scan.
    cancelled: bool,
}

/// The scan of the app: at most one at a time.
pub struct ScanState {
    inner: Mutex<Inner>,
    front: watch::Sender<bool>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            front: watch::channel(true).0,
        }
    }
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
    ///
    /// # Errors
    ///
    /// [`SCAN_RUNS`], no permission, no answer, or no code.
    pub async fn scan(&self, scanner: &dyn Scanner, limits: Limits) -> Result<String, PhoneError> {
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
                started: None,
                cancelled: false,
            });
            id
        };
        let _end = EndRun { state: self, id };
        let granted = scanner
            .permission()
            .await
            .map_err(|Failed| PhoneError::unavailable(NO_ANSWER))?;
        if !granted {
            return Err(PhoneError::invalid(NO_PERMISSION));
        }
        // The camera starts only while the app shows. [`Self::stop`] sets
        // `front` before it reads `started`, and this reads `front` under
        // the same lock as it sets `started`: a stop sees the start, or the
        // start sees the stop.
        let mut front = self.front.subscribe();
        loop {
            let shown = tokio::time::timeout_at(deadline, front.wait_for(|shown| *shown)).await;
            if shown.is_err() {
                return Err(PhoneError::unavailable(NO_CODE));
            }
            let mut inner = self.lock();
            if *self.front.borrow() {
                if let Some(run) = inner.run.as_mut() {
                    run.started = Some(Instant::now());
                }
                break;
            }
        }
        match tokio::time::timeout_at(deadline, scanner.scan()).await {
            Ok(Ok(text)) => Ok(text),
            // Also a phone with no camera (the iOS simulator), a refusal and
            // a stop: the user types the code.
            Ok(Err(Failed)) => Err(PhoneError::unavailable(NO_CODE)),
            Err(_) => {
                self.cancel_run(scanner, id, limits).await;
                Err(PhoneError::unavailable(NO_CODE))
            }
        }
    }

    /// The app goes away: a scan that runs ends, and a scan that did not
    /// start waits until the app shows again.
    pub async fn stop(&self, scanner: &dyn Scanner, limits: Limits) {
        self.front.send_replace(false);
        let id = self
            .lock()
            .run
            .as_ref()
            .and_then(|run| run.started.map(|_| run.id));
        if let Some(id) = id {
            self.cancel_run(scanner, id, limits).await;
        }
    }

    /// The app shows again.
    pub fn back(&self) {
        self.front.send_replace(true);
    }

    /// Sends `cancel` for the scan `id`, after its set-up time, once.
    async fn cancel_run(&self, scanner: &dyn Scanner, id: u64, limits: Limits) {
        let started = self
            .lock()
            .run
            .as_ref()
            .filter(|run| run.id == id)
            .and_then(|run| run.started);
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::{Notify, oneshot};

    use super::*;

    const TEST_LIMITS: Limits = Limits {
        scan: Duration::from_secs(120),
        setup: Duration::from_secs(2),
    };

    /// A camera with a permission answer and a scan that the test ends.
    #[derive(Default)]
    struct FakeScanner {
        answer: Mutex<Option<oneshot::Receiver<bool>>>,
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
        fn permission(&self) -> BoxFuture<'_, Result<bool, Failed>> {
            let answer = self.answer.lock().unwrap().take();
            Box::pin(async move {
                match answer {
                    Some(answer) => answer.await.map_err(|_| Failed),
                    None => Ok(true),
                }
            })
        }

        /// Runs until a `cancel`, as the plugin does with no code in view.
        fn scan(&self) -> BoxFuture<'_, Result<String, Failed>> {
            self.scans.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                self.cancelled.notified().await;
                Err(Failed)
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

    /// Review of PR #643, P3-1: a second scan while one runs gets an answer
    /// at once, and the first scan keeps the camera and its stop.
    #[tokio::test(start_paused = true)]
    async fn a_second_scan_while_one_runs_gets_an_answer_at_once() {
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        let (first_state, first_scanner) = (state.clone(), scanner.clone());
        let first =
            tokio::spawn(async move { first_state.scan(&*first_scanner, TEST_LIMITS).await });
        settle().await;
        assert_eq!(scanner.scans(), 1);
        let second = state.scan(&*scanner, TEST_LIMITS).await.unwrap_err();
        assert_eq!(second.message, SCAN_RUNS);
        assert_eq!(
            scanner.scans(),
            1,
            "the second scan does not reach the camera"
        );
        // The stop still ends the first scan, after the set-up time.
        state.stop(&*scanner, TEST_LIMITS).await;
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(first.await.unwrap().unwrap_err().message, NO_CODE);
        // Then a new scan can run.
        state.back();
        let (third_state, third_scanner) = (state.clone(), scanner.clone());
        let third =
            tokio::spawn(async move { third_state.scan(&*third_scanner, TEST_LIMITS).await });
        settle().await;
        assert_eq!(scanner.scans(), 2);
        third.abort();
    }

    /// Review of PR #643, P3-1: a stop that comes before the start of the
    /// camera (during the question, or after the answer) holds the start
    /// until the app shows again. With no return, the scan ends at its time
    /// limit and the camera never starts.
    #[tokio::test(start_paused = true)]
    async fn a_stop_before_the_start_holds_the_camera_until_the_app_shows() {
        let state = Arc::new(ScanState::default());
        let (scanner, answer) = FakeScanner::held();
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let scan = tokio::spawn(async move { task_state.scan(&*task_scanner, TEST_LIMITS).await });
        settle().await;
        state.stop(&*scanner, TEST_LIMITS).await;
        answer.send(true).unwrap();
        settle().await;
        assert_eq!(scanner.scans(), 0, "no camera while the app is away");
        assert_eq!(scanner.cancels(), 0);
        state.back();
        settle().await;
        assert_eq!(scanner.scans(), 1, "the camera starts when the app shows");
        state.stop(&*scanner, TEST_LIMITS).await;
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);

        // No return: the time limit ends the scan with no camera.
        let (scanner, answer) = FakeScanner::held();
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        state.back();
        let scan = tokio::spawn(async move { task_state.scan(&*task_scanner, TEST_LIMITS).await });
        settle().await;
        answer.send(true).unwrap();
        state.stop(&*scanner, TEST_LIMITS).await;
        settle().await;
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        assert_eq!(scanner.scans(), 0);
        assert_eq!(scanner.cancels(), 0);
    }

    /// Review of PR #643, P3-2: a stop right after the start of the camera
    /// sends `cancel` only after the set-up time of the scan, and only once.
    #[tokio::test(start_paused = true)]
    async fn a_stop_in_the_first_moments_waits_for_the_set_up() {
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let scan = tokio::spawn(async move { task_state.scan(&*task_scanner, TEST_LIMITS).await });
        settle().await;
        assert_eq!(scanner.scans(), 1);
        let (stop_state, stop_scanner) = (state.clone(), scanner.clone());
        let stop = tokio::spawn(async move { stop_state.stop(&*stop_scanner, TEST_LIMITS).await });
        settle().await;
        tokio::time::advance(TEST_LIMITS.setup - Duration::from_millis(10)).await;
        settle().await;
        assert_eq!(scanner.cancels(), 0, "no cancel in the set-up time");
        tokio::time::advance(Duration::from_millis(20)).await;
        stop.await.unwrap();
        assert_eq!(scanner.cancels(), 1);
        assert_eq!(scan.await.unwrap().unwrap_err().message, NO_CODE);
        // A second stop after the end sends nothing.
        state.stop(&*scanner, TEST_LIMITS).await;
        assert_eq!(scanner.cancels(), 1);
    }

    /// The time limit ends a scan with one `cancel`, and a no as the
    /// permission answer starts no camera.
    #[tokio::test(start_paused = true)]
    async fn the_time_limit_and_a_refusal_end_the_scan() {
        let state = ScanState::default();
        let scanner = FakeScanner::default();
        let ended = state.scan(&scanner, TEST_LIMITS).await.unwrap_err();
        assert_eq!(ended.message, NO_CODE);
        assert_eq!((scanner.scans(), scanner.cancels()), (1, 1));
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let refused = state.scan(&*scanner, TEST_LIMITS).await.unwrap_err();
        assert_eq!(refused.message, NO_PERMISSION);
        assert_eq!(scanner.scans(), 0);
    }
}
