//! The state of a camera scan of the pairing code (`docs/design-phone.md`,
//! section 8.1; #613). `src/camera.rs` gives the plugin of each phone as a
//! [`Scanner`]; this file has no plugin, so the host tests run it with a
//! fake scanner.
//!
//! - One scan at a time. A second scan while one runs gets [`SCAN_RUNS`] at
//!   once. The native classes of the plugin keep one open call, and a second
//!   scan would replace it with no answer.
//! - The camera starts right after the answer to the permission question,
//!   when the app says that it may ([`ScanHost::may_start`]: the app is
//!   unlocked and in front). On Android the answer comes before `Resumed`,
//!   and the app decides at the answer ([`Permission::asked`] tells it if
//!   the OS showed a question). On iOS only "did become active" ends a time
//!   away (`crate::returns`, #646), so the scan waits up to [`Limits::back`]
//!   for it ([`ScanHost::waits_for_return`]). A "going away" during the
//!   permission step does not end the scan.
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

/// The answer of the permission step ([`permission`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permission {
    /// The phone gives the permission.
    pub granted: bool,
    /// The OS showed the camera question: the state of the permission
    /// changed with the request.
    pub asked: bool,
}

/// The state of the camera permission that the plugin gives: "granted",
/// "denied", or another word ("prompt"; on Android also
/// "prompt-with-rationale").
pub const GRANTED: &str = "granted";
/// See [`GRANTED`].
pub const DENIED: &str = "denied";

/// The commands of the camera plugin.
pub trait Scanner: Send + Sync {
    /// The state of the camera permission (`checkPermissions`).
    fn check(&self) -> BoxFuture<'_, Result<String, Failed>>;
    /// Asks for the camera (`requestPermissions`). Gives the state in the
    /// answer.
    fn request(&self) -> BoxFuture<'_, Result<String, Failed>>;
    /// Reads one QR code over the whole screen. Gives its text.
    fn scan(&self) -> BoxFuture<'_, Result<String, Failed>>;
    /// Ends the open scan: the camera closes and `scan` gives an error.
    fn cancel(&self) -> BoxFuture<'_, ()>;
}

/// The permission step. A decided permission ([`GRANTED`] or [`DENIED`])
/// sends no request. Else the request goes out, `host` hears that it
/// returned ([`ScanHost::request_returned`]), and the state is read
/// again: the answer counts as a question ([`Permission::asked`]) only when
/// the state changed. An answer that changes nothing (iOS gives "prompt"
/// also for a camera that the phone does not allow to change, so no
/// question shows) counts as no question, and so does an error of the
/// second read. Both fail safe: the caller then does not end a time away.
///
/// # Errors
///
/// An error of the plugin in the first read or in the request.
pub async fn permission(scanner: &dyn Scanner, host: &dyn ScanHost) -> Result<Permission, Failed> {
    let before = scanner.check().await?;
    if before == GRANTED || before == DENIED {
        return Ok(Permission {
            granted: before == GRANTED,
            asked: false,
        });
    }
    let answer = scanner.request().await?;
    host.request_returned();
    let asked = match scanner.check().await {
        Ok(after) => after != before,
        Err(Failed) => false,
    };
    Ok(Permission {
        granted: answer == GRANTED,
        asked,
    })
}

/// What the app decides around the permission step of a scan.
pub trait ScanHost: Sync {
    /// The permission step got its answer. `asked`: the OS showed the
    /// camera question ([`Permission::asked`]).
    fn answered(&self, asked: bool);
    /// The request of the permission step returned, before the second read
    /// of the state. [`ScanHost::answered`] can then refuse a "going away"
    /// that came after this point: it is not the question. A host that does
    /// not keep this point ends no time away at the answer.
    fn request_returned(&self) {}
    /// After the answer, the scan waits up to [`Limits::back`] until the
    /// camera may start ([`ScanHost::may_start`]): the answer does not end
    /// a time away, and the return event of the OS comes right after it
    /// (iOS: "did become active", #646). The default: no wait.
    fn waits_for_return(&self) -> bool {
        false
    }
    /// The camera may start now: the app is unlocked and in front.
    fn may_start(&self) -> bool;
}

/// The times of a scan.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The longest scan, from its call.
    pub scan: Duration,
    /// No `cancel` before the scan has run this long.
    pub setup: Duration,
    /// The longest wait for the return event after the answer
    /// ([`ScanHost::waits_for_return`]).
    pub back: Duration,
}

/// How often the scan reads [`ScanHost::may_start`] while it waits for the
/// return event.
const BACK_POLL: Duration = Duration::from_millis(50);

/// The times of the app.
pub const LIMITS: Limits = Limits {
    scan: Duration::from_secs(120),
    setup: Duration::from_secs(2),
    back: Duration::from_secs(3),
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
    /// `host` hears the answer of the permission step, and says if the
    /// camera may start ([`ScanHost::may_start`], read in the same hold as
    /// the start of the camera).
    ///
    /// # Errors
    ///
    /// [`SCAN_RUNS`], no permission, no answer, or no code.
    pub async fn scan(
        &self,
        scanner: &dyn Scanner,
        limits: Limits,
        host: &dyn ScanHost,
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
        let permission = match tokio::time::timeout_at(deadline, permission(scanner, host)).await {
            Ok(Ok(permission)) => permission,
            Ok(Err(Failed)) | Err(_) => return Err(PhoneError::unavailable(NO_ANSWER)),
        };
        host.answered(permission.asked);
        if !permission.granted {
            return Err(PhoneError::invalid(NO_PERMISSION));
        }
        if host.waits_for_return() {
            let until = deadline.min(Instant::now() + limits.back);
            while !host.may_start() && !self.left(id) && Instant::now() < until {
                tokio::time::sleep(BACK_POLL).await;
            }
        }
        // The check and the start in one hold: a "leave" sees the start, or
        // the start sees the "leave". The app can lock or go away in the
        // permission step or after the answer: then no camera. A "going
        // away" after this hold sees the start and ends the scan.
        {
            let mut inner = self.lock();
            let Some(run) = inner.run.as_mut().filter(|run| run.id == id) else {
                return Err(PhoneError::unavailable(NO_CODE));
            };
            if matches!(run.phase, Phase::Asking { left: true }) || !host.may_start() {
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

    /// The user left the scan `id` in the permission step ([`Self::leave`]),
    /// or the scan is no longer the one that runs.
    fn left(&self, id: u64) -> bool {
        self.lock()
            .run
            .as_ref()
            .is_none_or(|run| run.id != id || matches!(run.phase, Phase::Asking { left: true }))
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
    /// locked. A scan in the permission step starts no camera. Gives the
    /// scan to end with [`Self::cancel_after_setup`] when its camera
    /// started.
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
        back: Duration::from_secs(3),
    };

    /// The app: it counts the answers and says if the camera may start.
    struct TestHost {
        answers: Mutex<Vec<bool>>,
        start: AtomicBool,
    }

    impl TestHost {
        /// The app is unlocked and in front.
        fn open() -> Self {
            Self {
                answers: Mutex::new(Vec::new()),
                start: AtomicBool::new(true),
            }
        }

        /// The app is locked or away.
        fn closed() -> Self {
            let host = Self::open();
            host.start.store(false, Ordering::SeqCst);
            host
        }

        fn answers(&self) -> Vec<bool> {
            self.answers.lock().unwrap().clone()
        }
    }

    impl ScanHost for TestHost {
        fn answered(&self, asked: bool) {
            self.answers.lock().unwrap().push(asked);
        }

        fn may_start(&self) -> bool {
            self.start.load(Ordering::SeqCst)
        }
    }

    /// A camera with a permission answer and a scan that the test ends.
    #[derive(Default)]
    struct FakeScanner {
        /// The question waits for this answer; with none, the permission
        /// was given before.
        answer: Mutex<Option<oneshot::Receiver<bool>>>,
        held: bool,
        given: Mutex<Option<bool>>,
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
                held: true,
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
        fn check(&self) -> BoxFuture<'_, Result<String, Failed>> {
            let state = match (self.held, *self.given.lock().unwrap()) {
                (false, _) | (true, Some(true)) => GRANTED,
                (true, Some(false)) => DENIED,
                (true, None) => "prompt",
            };
            Box::pin(async move { Ok(state.to_owned()) })
        }

        fn request(&self) -> BoxFuture<'_, Result<String, Failed>> {
            let answer = self.answer.lock().unwrap().take();
            Box::pin(async move {
                // A dropped sender: a question that never gets an answer.
                let Some(Ok(granted)) = (match answer {
                    Some(answer) => Some(answer.await),
                    None => None,
                }) else {
                    return std::future::pending().await;
                };
                *self.given.lock().unwrap() = Some(granted);
                Ok(if granted { GRANTED } else { DENIED }.to_owned())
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
        tokio::spawn(async move { state.scan(&*scanner, TEST_LIMITS, &TestHost::open()).await })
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
            .scan(&*scanner, TEST_LIMITS, &TestHost::open())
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
        let host = Arc::new(TestHost::open());
        let (task_state, task_scanner, task_host) = (state.clone(), scanner.clone(), host.clone());
        let scan = tokio::spawn(async move {
            task_state
                .scan(&*task_scanner, TEST_LIMITS, &*task_host)
                .await
        });
        settle().await;
        going_away(&state, &scanner).await;
        answer.send(true).unwrap();
        settle().await;
        assert_eq!(scanner.scans(), 1, "the camera starts after the answer");
        assert_eq!(scanner.cancels(), 0);
        assert_eq!(host.answers(), [true], "the answer of a question is told");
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
            task_state
                .scan(&*task_scanner, TEST_LIMITS, &TestHost::closed())
                .await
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
        let host = TestHost::open();
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let refused = state.scan(&*scanner, TEST_LIMITS, &host).await.unwrap_err();
        assert_eq!(refused.message, NO_PERMISSION);
        assert_eq!(host.answers(), [true], "a refusal is told as a question");
        assert_eq!(scanner.scans(), 0);
    }

    /// A permission step from a script: the states that `check` gives in
    /// order, and the answer of `request` (`None`: an error).
    struct Script {
        states: Mutex<std::collections::VecDeque<Option<&'static str>>>,
        answer: Option<&'static str>,
        requests: AtomicUsize,
    }

    impl Script {
        fn new(states: &[Option<&'static str>], answer: Option<&'static str>) -> Self {
            Self {
                states: Mutex::new(states.iter().copied().collect()),
                answer,
                requests: AtomicUsize::new(0),
            }
        }
    }

    impl Scanner for Script {
        fn check(&self) -> BoxFuture<'_, Result<String, Failed>> {
            let state = self.states.lock().unwrap().pop_front().unwrap();
            Box::pin(async move { state.map(str::to_owned).ok_or(Failed) })
        }

        fn request(&self) -> BoxFuture<'_, Result<String, Failed>> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { self.answer.map(str::to_owned).ok_or(Failed) })
        }

        fn scan(&self) -> BoxFuture<'_, Result<String, Failed>> {
            Box::pin(async { Err(Failed) })
        }

        fn cancel(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    /// Verify round 5 of PR #643, P2-1: the answer counts as a question only
    /// when the state of the permission changed with the request. A
    /// decided permission sends no request. A state that does not change
    /// (iOS gives "prompt" also for a camera that the phone does not allow
    /// to change) and an error of the second read count as no question.
    #[tokio::test]
    async fn the_answer_counts_as_a_question_only_when_the_state_changed() {
        let yes = |asked| Permission {
            granted: true,
            asked,
        };
        let no = |asked| Permission {
            granted: false,
            asked,
        };
        // The states of `check`, the answer of `request`, the result, and
        // the count of requests.
        type Case = (
            &'static [Option<&'static str>],
            Option<&'static str>,
            Permission,
            usize,
        );
        let cases: [Case; 7] = [
            (&[Some(GRANTED)], None, yes(false), 0),
            (&[Some(DENIED)], None, no(false), 0),
            (
                &[Some("prompt"), Some(GRANTED)],
                Some(GRANTED),
                yes(true),
                1,
            ),
            (&[Some("prompt"), Some(DENIED)], Some(DENIED), no(true), 1),
            (
                &[Some("prompt"), Some("prompt")],
                Some(DENIED),
                no(false),
                1,
            ),
            (
                &[Some("prompt-with-rationale"), Some("prompt-with-rationale")],
                Some(DENIED),
                no(false),
                1,
            ),
            (&[Some("prompt"), None], Some(GRANTED), yes(false), 1),
        ];
        for (states, answer, expected, requests) in cases {
            let script = Script::new(states, answer);
            let host = TestHost::open();
            let got = permission(&script, &host).await.unwrap();
            assert_eq!(got, expected, "{states:?} {answer:?}");
            assert_eq!(script.requests.load(Ordering::SeqCst), requests);
        }
        // An error of the first read or of the request: no answer.
        let host = TestHost::open();
        assert!(
            permission(&Script::new(&[None], None), &host)
                .await
                .is_err()
        );
        let failed = Script::new(&[Some("prompt")], None);
        assert!(permission(&failed, &host).await.is_err());
    }

    /// #646: the host hears the return of the request after the request and
    /// before the second read of the state, once. A decided permission and
    /// a failed request give no such point.
    #[tokio::test]
    async fn the_host_hears_the_return_of_the_request_before_the_second_read() {
        /// Keeps the count of reads still to come at each return.
        struct Order<'a> {
            script: &'a Script,
            seen: Mutex<Vec<(usize, usize)>>,
        }
        impl ScanHost for Order<'_> {
            fn answered(&self, _asked: bool) {}
            fn request_returned(&self) {
                let reads = self.script.states.lock().unwrap().len();
                let requests = self.script.requests.load(Ordering::SeqCst);
                self.seen.lock().unwrap().push((reads, requests));
            }
            fn may_start(&self) -> bool {
                true
            }
        }
        type Case = (&'static [Option<&'static str>], Option<&'static str>, bool);
        let cases: [Case; 4] = [
            (&[Some("prompt"), Some(GRANTED)], Some(GRANTED), true),
            (&[Some("prompt"), None], Some(GRANTED), true),
            (&[Some(GRANTED)], None, false),
            (&[Some("prompt")], None, false),
        ];
        for (states, answer, returned) in cases {
            let script = Script::new(states, answer);
            let order = Order {
                script: &script,
                seen: Mutex::new(Vec::new()),
            };
            let _ = permission(&script, &order).await;
            let expected = if returned { vec![(1, 1)] } else { Vec::new() };
            assert_eq!(*order.seen.lock().unwrap(), expected, "{states:?}");
        }
    }

    /// #646: a host that waits for the return event starts the camera when
    /// the app may start within [`Limits::back`], and else ends the scan at
    /// that limit with no camera. A host with no wait decides at once. A
    /// "leave" ends the wait.
    #[tokio::test(start_paused = true)]
    async fn the_wait_for_the_return_has_a_limit() {
        struct Returns {
            waits: bool,
            front_at: Option<Instant>,
        }
        impl ScanHost for Returns {
            fn answered(&self, _asked: bool) {}
            fn waits_for_return(&self) -> bool {
                self.waits
            }
            fn may_start(&self) -> bool {
                self.front_at.is_some_and(|at| Instant::now() >= at)
            }
        }
        let limits = Limits {
            scan: Duration::from_secs(10),
            setup: Duration::from_secs(2),
            back: Duration::from_secs(3),
        };
        let second = Duration::from_secs(1);
        // (waits, in front after, camera starts, the wait ends after)
        let cases = [
            (true, Some(second), 1, second),
            (true, None, 0, limits.back),
            (false, Some(second), 0, Duration::ZERO),
        ];
        for (waits, front_after, scans, ends_after) in cases {
            let state = ScanState::default();
            let scanner = FakeScanner::default();
            let start = Instant::now();
            let host = Returns {
                waits,
                front_at: front_after.map(|after| start + after),
            };
            let ended = state.scan(&scanner, limits, &host).await.unwrap_err();
            assert_eq!(ended.message, NO_CODE);
            assert_eq!(scanner.scans(), scans, "{waits} {front_after:?}");
            if scans == 0 {
                let waited = Instant::now() - start;
                assert!(
                    waited >= ends_after && waited < ends_after + second,
                    "{waited:?}"
                );
            }
        }

        // A "leave" in the wait ends it at once, with no camera.
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let start = Instant::now();
        let scan = tokio::spawn(async move {
            let host = Returns {
                waits: true,
                front_at: None,
            };
            task_state.scan(&*task_scanner, limits, &host).await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(state.leave(), None);
        let ended = scan.await.unwrap().unwrap_err();
        assert_eq!(ended.message, NO_CODE);
        assert_eq!(scanner.scans(), 0);
        assert!(Instant::now() - start < second);
    }

    /// Verify round 5, P3-1: the app goes away after the answer and before
    /// the camera starts: the check in the hold of the start sees it, and
    /// no camera starts.
    #[tokio::test(start_paused = true)]
    async fn a_going_away_after_the_answer_starts_no_camera() {
        struct AwayAtTheAnswer(AtomicBool);
        impl ScanHost for AwayAtTheAnswer {
            fn answered(&self, _asked: bool) {
                self.0.store(false, Ordering::SeqCst);
            }
            fn may_start(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let state = ScanState::default();
        let scanner = FakeScanner::default();
        let host = AwayAtTheAnswer(AtomicBool::new(true));
        let ended = state.scan(&scanner, TEST_LIMITS, &host).await.unwrap_err();
        assert_eq!(ended.message, NO_CODE);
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
            back: Duration::from_secs(3),
        };
        let state = Arc::new(ScanState::default());
        let scanner = Arc::new(FakeScanner::default());
        scanner.deaf.store(true, Ordering::SeqCst);
        let (task_state, task_scanner) = (state.clone(), scanner.clone());
        let scan = tokio::spawn(async move {
            task_state
                .scan(&*task_scanner, limits, &TestHost::open())
                .await
        });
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
            state.scan(&*scanner, TEST_LIMITS, &TestHost::open()),
        )
        .await
        .expect("the time limit ends the question")
        .unwrap_err();
        assert_eq!(ended.message, NO_ANSWER);
        let next = FakeScanner::default();
        let ended = state
            .scan(&next, TEST_LIMITS, &TestHost::open())
            .await
            .unwrap_err();
        assert_eq!(ended.message, NO_CODE, "the next scan reaches the camera");
        assert_eq!(
            (next.scans(), next.cancels()),
            (1, 1),
            "the time limit ends it"
        );
        let (scanner, answer) = FakeScanner::held();
        answer.send(false).unwrap();
        let refused = state
            .scan(&*scanner, TEST_LIMITS, &TestHost::open())
            .await
            .unwrap_err();
        assert_eq!(refused.message, NO_PERMISSION);
        assert_eq!(scanner.scans(), 0);
    }
}
