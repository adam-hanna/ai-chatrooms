//! The wall clock of the hub (`docs/design-m2.md`, section 5.2).
//!
//! The hub reads the wall time only through [`WallClock`], so that a test
//! moves the time: the escalation timer of PRD 7.3, the turn rate and the
//! duplicate window of PRD 7.5. The supervisor keeps its own monotonic
//! `Clock` (`docs/design.md`, section 4.2).

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::model::UnixMillis;

/// A source of the wall time.
pub trait WallClock: Send + Sync {
    /// The time now, in milliseconds since the Unix epoch.
    fn now(&self) -> UnixMillis;
    /// A future that ends at `at` or later. A time in the past ends at once.
    fn sleep_until(&self, at: UnixMillis) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// The clock of the app: the system time and a tokio sleep.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl WallClock for SystemClock {
    fn now(&self) -> UnixMillis {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn sleep_until(&self, at: UnixMillis) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let wait = u64::try_from(at.saturating_sub(self.now())).unwrap_or(0);
        Box::pin(tokio::time::sleep(Duration::from_millis(wait)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_clock_is_after_the_year_2020() {
        assert!(SystemClock.now() > 1_577_836_800_000);
    }

    #[tokio::test]
    async fn a_time_in_the_past_ends_at_once() {
        tokio::time::timeout(Duration::from_secs(5), SystemClock.sleep_until(0))
            .await
            .unwrap();
    }
}
