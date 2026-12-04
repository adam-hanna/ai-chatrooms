//! The watchdog: the app binary with the hidden argument `--watchdog`
//! (`docs/design.md`, section 4.5).
//!
//! The core starts it one time, before the first agent, in a session of its
//! own, with a pipe as its stdin. The watchdog keeps the open entries in
//! memory. When the read returns end of file, the core is dead: the watchdog
//! runs the stop procedure with `Graceful::No` for each open entry and exits.
//!
//! Wave 0 (#56) declares the types. Issue #68 writes the bodies: until then
//! `run_if_requested` returns `false` and `WatchdogLink::start` fails.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::ProcessError;
use super::platform::ProcessIdentity;
use super::stop::StopTarget;

/// The hidden argument that makes the app binary run as the watchdog.
pub const WATCHDOG_ARG: &str = "--watchdog";

/// `main` calls this first. If the hidden argument `--watchdog` is present, it
/// runs the watchdog loop and returns `true`, and `main` then exits.
///
/// Wave 0 body: it always returns `false`. Issue #68 writes the loop.
pub fn run_if_requested() -> bool {
    false
}

/// The write end of the pipe to the watchdog.
#[derive(Debug)]
pub struct WatchdogLink {
    _private: (),
}

/// One entry on the stdin of the watchdog: one JSON line each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
pub enum WatchdogEntry {
    Started {
        id: String,
        target: StopTarget,
    },
    Descendants {
        id: String,
        descendants: Vec<ProcessIdentity>,
    },
    Ended {
        id: String,
    },
}

impl WatchdogLink {
    /// Starts the watchdog process.
    ///
    /// # Errors
    ///
    /// Wave 0 body: it always returns [`ProcessError::NotImplemented`].
    pub fn start(_app_executable: &Path) -> Result<Self, ProcessError> {
        Err(ProcessError::NotImplemented("the watchdog (issue #68)"))
    }

    /// Writes one entry. A failed write is logged. It never blocks for long.
    pub fn send(&self, entry: &WatchdogEntry) {
        tracing::warn!(?entry, "the watchdog is not implemented (issue #68)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wave_0_watchdog_is_not_requested_and_does_not_start() {
        assert!(!run_if_requested());
        assert!(matches!(
            WatchdogLink::start(Path::new("/nonexistent")),
            Err(ProcessError::NotImplemented(_))
        ));
    }

    #[test]
    fn an_entry_is_one_json_line() {
        let entry = WatchdogEntry::Ended { id: "c1".into() };
        let line = serde_json::to_string(&entry).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<WatchdogEntry>(&line).unwrap(), entry);
    }
}
