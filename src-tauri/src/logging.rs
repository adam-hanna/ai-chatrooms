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
//! The same filter hides each line of the network crates of remote access
//! (the targets of [`NET_TARGETS`]: `iroh`, `noq`, `netwatch`, `n0_`) below
//! WARN, also when `RUST_LOG` names them. Their debug and trace lines hold
//! endpoint IDs in full, on the computer also the public pairing key, which
//! must not reach a log at a level that a user can turn on
//! (`docs/design-phone.md`, section 8.1; phone issue 1.1).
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
//! # The log file (PRD 12, "Logs"; `docs/design-m4.md`, section 12)
//!
//! A second layer writes the same events to `<data dir>/logs/aichatrooms.log`
//! (folder mode 0700, file mode 0600), with the same filter and no colour
//! codes. Before a write would make the file larger than 10 MiB, the files
//! rotate: at most 5 files, 50 MiB (`logging/rotate.rs`). Each event is one
//! write to the file, with no buffer, so the last lines before a crash are
//! on disk. The content rules above thus also apply to the file: at
//! `RUST_LOG=debug` it holds message bodies and tool inputs.
//!
//! The data directory is known only in `state::start`, after [`init`]. Until
//! [`attach_file`], the file layer keeps the lines in a small buffer in
//! memory (at most 256 lines and 64 KiB; the oldest go first, and one line
//! "<n> early lines were dropped" takes their place). `state::start` calls
//! [`attach_file`] only after `instance::claim` gave `Claim::First`, so a
//! second copy of the app never writes to the file of the first copy. The
//! watchdog (`--watchdog`) calls neither [`init`] nor [`attach_file`].
//!
//! [`capture`] formats its lines with the same layer as the file, so each
//! test that checks the content of a capture also checks the content of the
//! file.

mod rotate;

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use tracing::Dispatch;
use tracing::Metadata;
use tracing::Subscriber;
use tracing::dispatcher::DefaultGuard;
use tracing::subscriber::NoSubscriber;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::filter::combinator::And;
use tracing_subscriber::filter::{FilterExt, FilterFn, filter_fn};
use tracing_subscriber::fmt::FormatFields;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::{DefaultFields, Format, Writer};
use tracing_subscriber::fmt::time::{FormatTime, SystemTime};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

use self::rotate::RotatingFile;

const DEFAULT_FILTER: &str = "info";

/// The target prefix of the MCP library of the bus.
const RMCP_TARGET: &str = "rmcp";

/// The target prefixes of the network crates of remote access. Their lines
/// below WARN never pass, whatever `RUST_LOG` says.
pub const NET_TARGETS: [&str; 4] = ["iroh", "noq", "netwatch", "n0_"];

/// `true` when the line of `meta` may pass the cap of [`NET_TARGETS`].
fn net_line_passes(meta: &Metadata<'_>) -> bool {
    *meta.level() <= tracing::Level::WARN
        || !NET_TARGETS
            .iter()
            .any(|prefix| meta.target().starts_with(prefix))
}

/// The folder of the log files in the data directory.
pub const LOG_DIR: &str = "logs";

/// The name of the newest log file. The older files have the names
/// `aichatrooms.log.1` (the newest of them) to `aichatrooms.log.4`.
pub const LOG_FILE: &str = "aichatrooms.log";

/// A path for a log line or a text that the UI shows: the home directory is
/// `~`, so that the text does not name the account.
pub fn shown_path(path: &Path) -> String {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .or_else(|| crate::process::platform::PROFILE_VARIABLE.and_then(std::env::var_os))
        .map(PathBuf::from)
        .filter(|home| home.is_absolute() && home.parent().is_some());
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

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
        net_line_passes
    } else {
        |meta| {
            net_line_passes(meta)
                && (!meta.target().starts_with(RMCP_TARGET)
                    || *meta.level() <= tracing::Level::WARN)
        }
    };
    user.unwrap_or_else(|| EnvFilter::new(DEFAULT_FILTER))
        .and(filter_fn(cap))
}

/// The field format of the log file and of [`capture`]: the default one.
///
/// It is a type of its own for a reason. `tracing-subscriber` keeps the
/// formatted fields of a span in the span, one value for each field format
/// type, and the first layer that sees the span writes the value. With the
/// type `DefaultFields`, the file would get the span fields of the standard
/// error layer, with their colour codes.
#[derive(Default)]
struct PlainFields(DefaultFields);

impl<'writer> FormatFields<'writer> for PlainFields {
    fn format_fields<R: RecordFields>(&self, writer: Writer<'writer>, fields: R) -> fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// The format of the log file and of [`capture`]: the default format of
/// `tracing-subscriber`, with no colour codes, also in span fields.
fn plain_layer<S, W>(writer: W) -> tracing_subscriber::fmt::Layer<S, PlainFields, Format, W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'w> MakeWriter<'w> + 'static,
{
    tracing_subscriber::fmt::layer()
        .fmt_fields(PlainFields::default())
        .with_ansi(false)
        .with_writer(writer)
}

/// The file log of the process. [`init`] gives it to the file layer, and
/// [`attach_file`] gives it its folder.
static FILE_LOG: LazyLock<Arc<FileLog>> = LazyLock::new(|| Arc::new(FileLog::new()));

/// Installs the global `tracing` subscriber: one layer to standard error, one
/// to the log file (see "The log file" above). A second call has no effect.
pub fn init() {
    let rust_log = std::env::var(EnvFilter::DEFAULT_ENV).ok();
    // `try_init` fails only when a subscriber is already installed, for example
    // in tests. That is not an error.
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(log_filter(rust_log.as_deref())),
        )
        .with(plain_layer(Arc::clone(&FILE_LOG)).with_filter(log_filter(rust_log.as_deref())))
        .try_init();
}

/// Gives the file layer of [`init`] its folder: `<data_dir>/logs/`
/// (`docs/design-m4.md`, section 12). `state::start` calls it after the data
/// directory is known and `instance::claim` gave `Claim::First`. It makes the
/// folder, opens the file, writes the early lines, and from then on the file
/// layer writes each line to the file. A second call does nothing. When the
/// folder or the file cannot be made, the file layer stops, and standard
/// error gets one warning.
pub fn attach_file(data_dir: &Path) {
    let _ = FILE_LOG.attach(data_dir);
}

/// A dispatcher with only the file layer of [`init`]: the filter of
/// `rust_log` (the value of `RUST_LOG`), the format of the file, and `file`
/// in place of the file log of the process. Tests use it with a temporary
/// folder. Use it as a [`LogCapture::dispatch`]: set it as the default of
/// the thread, then call `tracing::callsite::rebuild_interest_cache`.
pub fn file_dispatch(rust_log: Option<&str>, file: Arc<FileLog>) -> Dispatch {
    KEEPER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
    Dispatch::new(
        tracing_subscriber::registry().with(plain_layer(file).with_filter(log_filter(rust_log))),
    )
}

/// The limits of a [`FileLog`]. The default holds the values of
/// `docs/design-m4.md`, section 12. Tests use smaller ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLimits {
    /// The largest size of one file in bytes. A larger event gets a file of
    /// its own.
    pub file_bytes: u64,
    /// The count of files: the file and its older copies. At least 2.
    pub files: usize,
    /// The most lines that the early buffer keeps.
    pub early_lines: usize,
    /// The most bytes that the early buffer keeps.
    pub early_bytes: usize,
}

impl Default for FileLimits {
    fn default() -> Self {
        Self {
            file_bytes: 10 * 1024 * 1024,
            files: 5,
            early_lines: 256,
            early_bytes: 64 * 1024,
        }
    }
}

/// What [`FileLog::attach`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attach {
    /// The file is open. The early lines are in it.
    Attached,
    /// The folder or the file could not be made. The file log is off, and
    /// standard error got one warning.
    Failed,
    /// An earlier call attached the file or failed. This call did nothing.
    Ignored,
}

/// The sink of the file layer: the early buffer, then the rotating file.
/// `&FileLog` is the writer of the layer: each write is one event.
pub struct FileLog {
    limits: FileLimits,
    sink: Mutex<Sink>,
}

enum Sink {
    Early(EarlyLines),
    File { file: RotatingFile, reported: bool },
    Off,
}

/// The lines before the file is known.
#[derive(Default)]
struct EarlyLines {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    dropped: u64,
    /// The time stamp of the newest dropped line, so that the "dropped"
    /// line keeps the order of the times in the file.
    dropped_time: Option<String>,
}

impl EarlyLines {
    fn push(&mut self, line: &[u8], limits: &FileLimits) {
        self.lines.push_back(line.to_vec());
        self.bytes = self.bytes.saturating_add(line.len());
        while self.lines.len() > limits.early_lines || self.bytes > limits.early_bytes {
            let Some(oldest) = self.lines.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(oldest.len());
            self.dropped = self.dropped.saturating_add(1);
            self.dropped_time = time_stamp(&oldest).or_else(|| self.dropped_time.take());
        }
    }
}

impl Default for FileLog {
    fn default() -> Self {
        Self::new()
    }
}

impl FileLog {
    /// A file log with the limits of `docs/design-m4.md`, section 12.
    pub fn new() -> Self {
        Self::with_limits(FileLimits::default())
    }

    /// A file log with `limits`. It keeps the lines in memory until
    /// [`FileLog::attach`].
    pub fn with_limits(limits: FileLimits) -> Self {
        Self {
            limits,
            sink: Mutex::new(Sink::Early(EarlyLines::default())),
        }
    }

    fn sink(&self) -> MutexGuard<'_, Sink> {
        self.sink.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens `<data_dir>/logs/aichatrooms.log` and writes the early lines to
    /// it. Only the first call does something. See [`attach_file`].
    pub fn attach(&self, data_dir: &Path) -> Attach {
        let folder = data_dir.join(LOG_DIR);
        let mut sink = self.sink();
        let Sink::Early(early) = &mut *sink else {
            return Attach::Ignored;
        };
        let early = std::mem::take(early);
        match RotatingFile::open(&folder, LOG_FILE, self.limits.file_bytes, self.limits.files) {
            Ok(mut file) => {
                let mut result = Ok(());
                if early.dropped > 0 {
                    result =
                        result.and(file.write(&dropped_line(early.dropped, early.dropped_time)));
                }
                for line in &early.lines {
                    result = result.and(file.write(line));
                }
                let reported = result.is_err();
                *sink = Sink::File { file, reported };
                drop(sink);
                if let Err(error) = result {
                    report_write_error(&error);
                }
                Attach::Attached
            }
            Err(error) => {
                *sink = Sink::Off;
                // Free the lock first: the file layer gets this event too,
                // and drops it.
                drop(sink);
                tracing::warn!(
                    %error,
                    folder = %folder.display(),
                    "cannot open the log file; the app writes no log file in this run"
                );
                Attach::Failed
            }
        }
    }

    /// Takes one event of the file layer.
    fn write_event(&self, bytes: &[u8]) {
        let mut sink = self.sink();
        match &mut *sink {
            Sink::Early(early) => early.push(bytes, &self.limits),
            Sink::File { file, reported } => {
                if let Err(error) = file.write(bytes)
                    && !*reported
                {
                    *reported = true;
                    drop(sink);
                    report_write_error(&error);
                }
            }
            Sink::Off => {}
        }
    }
}

impl io::Write for &FileLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_event(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The line that takes the place of the early lines that the buffer
/// dropped, in the format of the file layer.
fn dropped_line(count: u64, time: Option<String>) -> Vec<u8> {
    let time = time.unwrap_or_else(|| {
        let mut now = String::new();
        let _ = SystemTime.format_time(&mut Writer::new(&mut now));
        now
    });
    format!(
        "{time}  WARN {}: {count} early lines were dropped\n",
        module_path!()
    )
    .into_bytes()
}

/// The time stamp at the start of a line of the file layer: the first word,
/// when it starts with a digit. `None` for a line with no time stamp.
fn time_stamp(line: &[u8]) -> Option<String> {
    let word = line.split(|byte| *byte == b' ').next()?;
    if !word.first().is_some_and(u8::is_ascii_digit) || word.len() > 64 {
        return None;
    }
    std::str::from_utf8(word).ok().map(str::to_owned)
}

/// The first write error of the log file goes to standard error, directly:
/// an event from the writer of the file layer would come back to it. The
/// next errors are not shown.
fn report_write_error(error: &io::Error) {
    eprintln!("cannot write the log file: {error}. The next errors of the log file are not shown");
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
    // The layer of the log file: each check of a capture also holds for the
    // file.
    let subscriber = tracing_subscriber::registry()
        .with(plain_layer(move || BufferWriter(Arc::clone(&writer))))
        .with(LevelFilter::from_level(level));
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

    /// The lines of the network crates of remote access below WARN never
    /// pass, also when `RUST_LOG` names them (phone issue 1.1).
    #[test]
    fn the_network_crates_of_remote_access_log_only_warnings() {
        for rust_log in [
            None,
            Some("trace"),
            Some("info,iroh=trace,noq=trace,netwatch=trace,n0_watcher=trace"),
            Some("trace,rmcp=trace"),
        ] {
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
                tracing::trace!(target: "iroh::socket::mapped_addrs", "iroh trace line");
                tracing::debug!(target: "iroh::endpoint", "iroh debug line");
                tracing::info!(target: "iroh_relay::client", "relay info line");
                tracing::debug!(target: "noq_proto::connection", "noq debug line");
                tracing::debug!(target: "netwatch::interfaces", "netwatch debug line");
                tracing::debug!(target: "n0_watcher", "watcher debug line");
                tracing::warn!(target: "iroh::socket", "iroh warn line");
                tracing::info!(target: "ai_chatrooms::remote", "app info line");
            });
            let text = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
            for hidden in [
                "iroh trace line",
                "iroh debug line",
                "relay info line",
                "noq debug line",
                "netwatch debug line",
                "watcher debug line",
            ] {
                assert!(!text.contains(hidden), "{rust_log:?}: {text}");
            }
            assert!(text.contains("iroh warn line"), "{rust_log:?}: {text}");
            assert!(text.contains("app info line"), "{rust_log:?}: {text}");
        }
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
