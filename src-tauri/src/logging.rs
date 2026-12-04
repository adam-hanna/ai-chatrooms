//! Diagnostic logs through `tracing`.
//!
//! The logs go to standard error. Set `RUST_LOG` to change the filter, for
//! example `RUST_LOG=ai_chatrooms=debug`. The default is `info`.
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
//! yet.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::subscriber::DefaultGuard;
use tracing_subscriber::EnvFilter;

const DEFAULT_FILTER: &str = "info";

/// Installs the global `tracing` subscriber. A second call has no effect.
pub fn init() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    // `try_init` fails only when a subscriber is already installed, for example
    // in tests. That is not an error.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// The log lines of one test, in memory. Drop it to stop the capture.
pub struct LogCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    _guard: DefaultGuard,
}

impl LogCapture {
    /// The text of each line so far, with no colour codes.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().unwrap_or_else(PoisonError::into_inner))
            .into_owned()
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

/// Captures each log line at `level` or more severe, of the current thread,
/// until the returned value is dropped. Tests use it to check that no secret
/// (a token, a bus URL, a value of the environment, a message body) is logged.
///
/// The capture is for the current thread only. Use it in a test on the
/// current-thread runtime (the default of `#[tokio::test]`), where each
/// spawned task runs on the same thread.
pub fn capture(level: tracing::Level) -> LogCapture {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&buffer);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(false)
        .with_writer(move || BufferWriter(Arc::clone(&writer)))
        .finish();
    LogCapture {
        buffer,
        _guard: tracing::subscriber::set_default(subscriber),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
