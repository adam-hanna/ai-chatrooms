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

/// The clock of the app: the system time and a tokio sleep. A long sleep
/// can end late after the computer sleeps; the hub then checks the time
/// again (`moderation::on_deadline`).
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

/// A clock that moves only when a test moves it. `sleep_until` ends when
/// [`ManualClock::set`] or [`ManualClock::advance`] reaches its time. The
/// hub tests use it for the escalation timer (PRD 7.3) and the windows of
/// PRD 7.5, so that no test waits for the real time.
#[derive(Debug)]
pub struct ManualClock {
    now: tokio::sync::watch::Sender<UnixMillis>,
}

impl ManualClock {
    /// A clock at `start`.
    pub fn new(start: UnixMillis) -> Self {
        Self {
            now: tokio::sync::watch::Sender::new(start),
        }
    }

    /// Sets the time. A time before the current time is ignored: the wall
    /// clock of the hub does not move back.
    pub fn set(&self, at: UnixMillis) {
        self.now.send_if_modified(|now| {
            if at > *now {
                *now = at;
                true
            } else {
                false
            }
        });
    }

    /// Moves the time forward by `millis`.
    pub fn advance(&self, millis: UnixMillis) {
        let at = self.now().saturating_add(millis);
        self.set(at);
    }
}

impl WallClock for ManualClock {
    fn now(&self) -> UnixMillis {
        *self.now.borrow()
    }

    fn sleep_until(&self, at: UnixMillis) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let mut time = self.now.subscribe();
        Box::pin(async move {
            // `wait_for` checks the current value first, so a time that is
            // already due ends at once. The sender lives as long as the
            // clock: when it is gone, the time never comes.
            if time.wait_for(|now| *now >= at).await.is_err() {
                std::future::pending::<()>().await;
            }
        })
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
    async fn a_manual_sleep_ends_when_the_time_reaches_it() {
        let clock = ManualClock::new(1_000);
        tokio::time::timeout(Duration::from_secs(5), clock.sleep_until(1_000))
            .await
            .unwrap();
        let mut sleep = clock.sleep_until(5_000);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut sleep)
                .await
                .is_err()
        );
        clock.advance(3_000);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut sleep)
                .await
                .is_err()
        );
        clock.set(500);
        assert_eq!(clock.now(), 4_000, "the clock does not move back");
        clock.advance(1_000);
        tokio::time::timeout(Duration::from_secs(5), sleep)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_time_in_the_past_ends_at_once() {
        tokio::time::timeout(Duration::from_secs(5), SystemClock.sleep_until(0))
            .await
            .unwrap();
    }
}
