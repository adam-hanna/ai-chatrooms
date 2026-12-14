//! Diagnostic logs through `tracing`.
//!
//! The logs go to standard error. Set `RUST_LOG` to change the filter, for
//! example `RUST_LOG=ai_chatrooms=debug`. The default is `info`. A second
//! filter hides each `rmcp` line below WARN, unless `RUST_LOG` names `rmcp`
//! itself: `rmcp` writes three INFO lines for each bus request, and its debug
//! lines hold the arguments of each tool call (PR #98). This filter only hides
//! lines. It never shows an `rmcp` line that `RUST_LOG` hides: with
//! `RUST_LOG=off`, `error` or `ai_chatrooms=debug`, no `rmcp` warning shows.
//!
//! Rules for every log line in the core (PRD 12):
//!
//! - Never log the environment of the core or of a child process. It can contain
//!   credentials.
//! - Log message bodies and tool inputs only at debug level.
//! - The `Debug` output of some types (for example `TurnInput`, `MessageDraft`,
//!   `HubCommand`, `DriverEvent`) holds message bodies and tool inputs. Log such
//!   a value only at debug level.
//!
//! Tests that check what the core logs use [`capture`].
//!
//! Rotating log files in the app data directory (PRD 12, "Logs") are not set up
//! yet. [`attach_file`] is the M4 contract of issue 1.2 (`docs/design-m4.md`,
//! section 12); it does nothing until that issue fills it.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use tracing::Dispatch;
use tracing::Metadata;
use tracing::dispatcher::DefaultGuard;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::filter::combinator::And;
use tracing_subscriber::filter::{FilterExt, FilterFn, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const DEFAULT_FILTER: &str = "info";

/// The target prefix of the MCP library of the bus.
const RMCP_TARGET: &str = "rmcp";

/// The filter of the log layer: the filter of `RUST_LOG` (an empty or a bad
/// value gives the default), and a second filter that hides each `rmcp` line
/// below WARN. The second filter can only hide lines. It hides nothing when
/// `RUST_LOG` names `rmcp`.
type LogFilter<S> = And<EnvFilter, FilterFn<fn(&Metadata<'_>) -> bool>, S>;

fn log_filter<S>(rust_log: Option<&str>) -> LogFilter<S> {
    let value = rust_log.map(str::trim).unwrap_or_default();
    let user = if value.is_empty() {
        None
    } else {
        EnvFilter::try_new(value).ok()
    };
    let names_rmcp = user.is_some() && value.contains(RMCP_TARGET);
    let cap: fn(&Metadata<'_>) -> bool = if names_rmcp {
        |_| true
    } else {
        |meta| !meta.target().starts_with(RMCP_TARGET) || *meta.level() <= tracing::Level::WARN
    };
    user.unwrap_or_else(|| EnvFilter::new(DEFAULT_FILTER))
        .and(filter_fn(cap))
}

/// Installs the global `tracing` subscriber. A second call has no effect.
pub fn init() {
    let filter = log_filter(std::env::var(EnvFilter::DEFAULT_ENV).ok().as_deref());
    // `try_init` fails only when a subscriber is already installed, for example
    // in tests. That is not an error.
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(filter),
        )
        .try_init();
}

/// M4 (`docs/design-m4.md`, section 12): gives the file layer its folder,
/// `<dir>`, after the data directory is known and `instance::claim` gave
/// `Claim::First`. A second call does nothing. Issue 1.2 fills it; until then
/// it does nothing, and the core logs only to standard error.
pub fn attach_file(dir: &Path) {
    let _ = dir;
}

/// The log lines of one test, in memory. Drop it to stop the capture.
pub struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    dispatch: Dispatch,
    _guard: DefaultGuard,
}

impl LogCapture {
    /// The text of each line so far, with no colour codes.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().unwrap_or_else(PoisonError::into_inner))
            .into_owned()
    }

    /// The dispatcher of this capture. Give it to work that runs on other
    /// threads, for example a future on a multi-thread runtime:
    /// `future.with_subscriber(logs.dispatch())` (trait
    /// `tracing::instrument::WithSubscriber`), or
    /// `tracing::dispatcher::with_default(&logs.dispatch(), || ...)` in a
    /// thread. The lines go to the same buffer.
    pub fn dispatch(&self) -> Dispatch {
        self.dispatch.clone()
    }
}

/// One shared buffer that the subscriber writes to.
struct BufferWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for BufferWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A dispatcher that lives as long as the process and wants no event. See
/// [`capture`] for the reason.
static KEEPER: OnceLock<Dispatch> = OnceLock::new();

/// Captures each log line at `level` or more severe, of the current thread,
/// until the returned value is dropped. Tests use it to check that no secret
/// (a token, a bus URL, a value of the environment, a message body) is logged.
///
/// # How to use
///
/// 1. Start the capture in the test, before the code under test runs:
///    `let logs = logging::capture(tracing::Level::TRACE);`.
/// 2. Give `logs.dispatch()` to each piece of the code under test that runs
///    on a different thread. The capture sees the current thread only:
///    - a future on a multi-thread runtime:
///      `tokio::spawn(future.with_subscriber(logs.dispatch()))` (trait
///      `tracing::instrument::WithSubscriber`). A task that the future
///      spawns needs the same wrap.
///    - `tokio::task::spawn_blocking` and `std::thread::spawn`: these are other
///      threads, also on the current-thread runtime of `#[tokio::test]`. Run
///      the closure in `tracing::dispatcher::with_default(&dispatch, || ...)`.
///    - a task that `tokio::spawn` starts on the current-thread runtime runs on
///      the test thread and needs nothing.
/// 3. Assert a line that you expect: a line that the code under test emits,
///    on each thread or task that can log the secret. Then assert that the
///    secret is in no line. Without the first assert, a test of "nothing is
///    logged" also passes when the capture saw nothing.
/// 4. Do not call `tracing::callsite::rebuild_interest_cache` and do not keep
///    your own second dispatcher: `capture` does both.
///
/// # Guarantee
///
/// After the first `capture` of the process, while a capture lives, it gets
/// each event at `level` or more severe that its thread emits (and each event
/// of work that got its `dispatch()`), also when other tests log from the
/// same call sites on other threads at the same time, with or without a
/// capture of their own. "Limits" gives the cases that it does not cover.
///
/// How: `tracing-core` 0.1 caches the interest of each call site. While at
/// most one dispatcher is registered, it computes the interest of a new call
/// site from the dispatcher of the thread that reaches the call site first.
/// That is often a test thread with no subscriber, so the call site becomes
/// `never` for each thread, and the same path can set the global maximum
/// level from that thread. The first call of `capture` thus registers one
/// more dispatcher, [`NoSubscriber`], and keeps it for the life of the
/// process. With two dispatchers registered, `tracing-core` computes the
/// interest of each call site from all live dispatchers, under its lock, and
/// a call site that a capture wants is `sometimes`. `NoSubscriber` gives no
/// level hint, so the global maximum level stays `TRACE`. Each capture also
/// computes the interest of each call site again when it starts, which
/// repairs a call site that was cached as `never` before.
///
/// # Limits
///
/// - The capture is for the current thread. On the current-thread runtime
///   (the default of `#[tokio::test]`) each spawned task runs on that thread.
///   On a multi-thread runtime, or in a new thread, give [`LogCapture::dispatch`]
///   to the work, or it is not captured. A task that the work spawns needs the
///   dispatcher too.
/// - Only the first call of `capture` in a process registers the second
///   dispatcher. A call site that another thread reaches for the first time
///   at the same moment as that registration can still be cached as `never`.
///   The next `capture` repairs it.
/// - After the first capture, each disabled log call site costs one
///   `enabled` check. Use `capture` only in tests.
pub fn capture(level: tracing::Level) -> LogCapture {
    KEEPER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&buffer);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(move || BufferWriter(Arc::clone(&writer)))
        .finish();
    // `Dispatch::new` registers the dispatcher, which computes the interest
    // of each call site again.
    let dispatch = Dispatch::new(subscriber);
    let guard = tracing::dispatcher::set_default(&dispatch);
    // One more time, for a call site that a different thread registered while
    // the keeper was registered (see "Limits").
    tracing::callsite::rebuild_interest_cache();
    LogCapture {
        buffer,
        dispatch,
        _guard: guard,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::thread;

    use tracing::instrument::WithSubscriber;

    use super::*;

    /// The lines that the filter of `init` lets through, for one `RUST_LOG`.
    fn filtered(rust_log: Option<&str>) -> String {
        KEEPER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&buffer);
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || BufferWriter(Arc::clone(&writer)))
                .with_filter(log_filter(rust_log)),
        );
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            tracing::info!(target: "rmcp::service", "rmcp info line");
            tracing::debug!(target: "rmcp::service", "rmcp debug line");
            tracing::warn!(target: "rmcp::service", "rmcp warn line");
            tracing::error!(target: "rmcp::service", "rmcp error line");
            tracing::info!(target: "ai_chatrooms::bus_mcp", "app info line");
            tracing::debug!(target: "ai_chatrooms::bus_mcp", "app debug line");
        });
        let text = buffer.lock().unwrap().clone();
        String::from_utf8(text).unwrap()
    }

    /// `rmcp` writes three INFO lines for each bus request (PR #98). The
    /// filter of `init` keeps only its warnings, also with a user `RUST_LOG`
    /// that does not name `rmcp`.
    #[test]
    fn the_init_filter_keeps_only_rmcp_warnings() {
        for rust_log in [None, Some(""), Some("not a filter ==="), Some("info")] {
            let text = filtered(rust_log);
            assert!(text.contains("app info line"), "{rust_log:?}: {text}");
            assert!(text.contains("rmcp warn line"), "{rust_log:?}: {text}");
            assert!(!text.contains("rmcp info line"), "{rust_log:?}: {text}");
            assert!(!text.contains("app debug line"), "{rust_log:?}: {text}");
        }
        let text = filtered(Some("debug"));
        assert!(text.contains("app debug line"), "{text}");
        assert!(!text.contains("rmcp info line"), "{text}");
        assert!(!text.contains("rmcp debug line"), "{text}");
        // A user who names `rmcp` gets what the user asks for.
        let text = filtered(Some("info,rmcp=info"));
        assert!(text.contains("rmcp info line"), "{text}");
        assert!(!text.contains("rmcp debug line"), "{text}");
    }

    /// The `rmcp` filter only hides lines: it never shows an `rmcp` line that
    /// a stricter `RUST_LOG` hides (review of PR #124, P3-2).
    #[test]
    fn the_rmcp_filter_never_shows_more_than_rust_log() {
        let text = filtered(Some("off"));
        assert!(text.is_empty(), "{text}");
        let text = filtered(Some("error"));
        assert!(text.contains("rmcp error line"), "{text}");
        assert!(!text.contains("rmcp warn line"), "{text}");
        assert!(!text.contains("app info line"), "{text}");
        let text = filtered(Some("ai_chatrooms=debug"));
        assert!(text.contains("app debug line"), "{text}");
        assert!(!text.contains("rmcp"), "{text}");
    }

    /// `spawn_blocking` runs on another thread, also on the current-thread
    /// runtime: its lines need `dispatch()` (see "How to use").
    #[tokio::test]
    async fn spawn_blocking_needs_the_dispatch() {
        let logs = capture(tracing::Level::DEBUG);
        tokio::task::spawn_blocking(|| tracing::debug!("blocking line with no dispatch"))
            .await
            .unwrap();
        let dispatch = logs.dispatch();
        tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                tracing::debug!("blocking line with the dispatch");
            });
        })
        .await
        .unwrap();
        let text = logs.text();
        assert!(text.contains("blocking line with the dispatch"), "{text}");
        assert!(!text.contains("blocking line with no dispatch"), "{text}");
    }

    #[tokio::test]
    async fn capture_keeps_the_lines_of_its_level_and_of_spawned_tasks() {
        let logs = capture(tracing::Level::INFO);
        tracing::info!(token_count = 2, "visible line");
        tracing::debug!("hidden line");
        tokio::spawn(async { tracing::warn!("line of a task") })
            .await
            .unwrap();
        let text = logs.text();
        assert!(text.contains("visible line"), "{text}");
        assert!(text.contains("line of a task"), "{text}");
        assert!(!text.contains("hidden line"), "{text}");
        drop(logs);
        tracing::info!("after the capture");
    }

    /// Makes one function for each name. Each function has its own `debug!`
    /// call site, so each round of the hammer test races on a call site that
    /// no thread used before.
    macro_rules! call_sites {
        ($($name:ident),* $(,)?) => {
            $(fn $name(thread: usize, round: usize) {
                tracing::debug!(thread, round, "hammer line");
            })*
            const SITES: &[fn(usize, usize)] = &[$($name),*];
        };
    }

    call_sites!(
        s00, s01, s02, s03, s04, s05, s06, s07, s08, s09, s10, s11, s12, s13, s14, s15, s16, s17,
        s18, s19, s20, s21, s22, s23, s24, s25, s26, s27, s28, s29, s30, s31, s32, s33, s34, s35,
        s36, s37, s38, s39, s40, s41, s42, s43, s44, s45, s46, s47, s48, s49, s50, s51, s52, s53,
        s54, s55, s56, s57, s58, s59, s60, s61, s62, s63,
    );

    /// Many threads reach new call sites at the same moment, one with a
    /// capture and the others with none. The capture gets each of its lines.
    /// Without the keeper of `capture`, this test fails.
    #[test]
    fn a_capture_misses_no_line_while_other_threads_log_with_no_capture() {
        const THREADS: usize = 12;
        const REPEATS: usize = 50;
        // The first capture of the process registers the keeper. The
        // guarantee starts after it (see "Limits" of `capture`).
        drop(capture(tracing::Level::DEBUG));
        let barrier = Arc::new(Barrier::new(THREADS));
        let workers: Vec<_> = (0..THREADS)
            .map(|thread_index| {
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    let mut misses = Vec::new();
                    for (round, site) in SITES.iter().enumerate() {
                        // One thread of each round has a capture: the race
                        // of `tracing-core` occurs only while one capture is
                        // the only dispatcher. The thread changes from round
                        // to round.
                        let captured = thread_index == round % THREADS;
                        let logs = captured.then(|| capture(tracing::Level::DEBUG));
                        barrier.wait();
                        for _ in 0..REPEATS {
                            site(thread_index, round);
                        }
                        if let Some(logs) = logs {
                            let lines = logs.text().matches("hammer line").count();
                            if lines != REPEATS {
                                misses.push(format!("round {round}: {lines} lines"));
                            }
                        }
                        barrier.wait();
                    }
                    misses
                })
            })
            .collect();
        let misses: Vec<String> = workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect();
        assert!(misses.is_empty(), "{misses:?}");
    }

    /// A capture holds only the lines of its own thread.
    #[test]
    fn a_capture_holds_no_line_of_another_thread() {
        let logs = capture(tracing::Level::DEBUG);
        thread::spawn(|| tracing::debug!("line of another thread"))
            .join()
            .unwrap();
        tracing::debug!("line of this thread");
        let text = logs.text();
        assert!(text.contains("line of this thread"), "{text}");
        assert!(!text.contains("line of another thread"), "{text}");
    }

    /// On a multi-thread runtime, `dispatch` gives the capture to each future.
    #[test]
    fn dispatch_captures_futures_on_a_multi_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .build()
            .unwrap();
        let logs = capture(tracing::Level::DEBUG);
        runtime.block_on(async {
            let tasks: Vec<_> = (0..32)
                .map(|task| {
                    tokio::spawn(
                        async move {
                            tokio::task::yield_now().await;
                            tracing::debug!(task, "line of a worker");
                        }
                        .with_subscriber(logs.dispatch()),
                    )
                })
                .collect();
            for task in tasks {
                task.await.unwrap();
            }
        });
        assert_eq!(logs.text().matches("line of a worker").count(), 32);
    }
}
