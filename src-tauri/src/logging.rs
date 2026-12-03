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
//!
//! Rotating log files in the app data directory (PRD 12, "Logs") are not set up
//! yet.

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
