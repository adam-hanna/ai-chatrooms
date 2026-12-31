//! The clock of the phone app (docs/design-phone.md, section 16.1, issue
//! 5.1): the clock of the shared crate, and for the app lock a clock of the
//! OS that goes on while the phone sleeps and that nobody can set.
//!
//! The monotonic clock of Rust (`std::time::Instant`) may stop while the
//! phone sleeps (the docs of Rust do not say if it counts a suspend), so
//! the time away of the app lock does not use it. [`PhoneClock::boot_ms`]
//! reads, through the safe `rustix::time::clock_gettime`:
//!
//! - Android and Linux: `CLOCK_BOOTTIME`. The Linux man page: a clock that
//!   nobody can set, the same as `CLOCK_MONOTONIC`, but it also counts the
//!   time while the system is suspended. The clock of
//!   `SystemClock.elapsedRealtime()` of Android ("include deep sleep").
//! - iOS and macOS: `CLOCK_MONOTONIC`. The Darwin man page: it goes on
//!   while the system is asleep, and only `CLOCK_REALTIME` can be set.
//!   (Not verified on an iPhone: that it does not move when the user sets
//!   the clock, section 24.)
//! - Another system (a host of the tests that is not one of these): the
//!   monotonic clock of Rust. The phone app does not run there.
//!
//! No reading of this clock goes to a file: the time away is only in the
//! memory of the process, and a new process starts locked (section 16.1).

use std::time::Duration;

use aichatrooms_remote::client::{BoxFuture, Clock, SystemClock};

/// The clock of the app: the time of the OS and the timer of tokio
/// ([`SystemClock`]), and [`PhoneClock::boot_ms`] for the app lock.
#[derive(Clone, Copy, Debug, Default)]
pub struct PhoneClock;

impl Clock for PhoneClock {
    fn now_ms(&self) -> i64 {
        SystemClock.now_ms()
    }

    fn monotonic_ms(&self) -> i64 {
        SystemClock.monotonic_ms()
    }

    fn boot_ms(&self) -> i64 {
        boot_ms()
    }

    fn sleep(&self, wait: Duration) -> BoxFuture<'static, ()> {
        SystemClock.sleep(wait)
    }
}

#[cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple"))]
#[allow(
    clippy::useless_conversion,
    reason = "the nanoseconds are a `c_long`: `i32` on a 32-bit phone"
)]
fn boot_ms() -> i64 {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    let id = rustix::time::ClockId::Boottime;
    #[cfg(target_vendor = "apple")]
    let id = rustix::time::ClockId::Monotonic;
    let now = rustix::time::clock_gettime(id);
    now.tv_sec
        .saturating_mul(1_000)
        .saturating_add(i64::from(now.tv_nsec) / 1_000_000)
}

#[cfg(not(any(target_os = "android", target_os = "linux", target_vendor = "apple")))]
fn boot_ms() -> i64 {
    SystemClock.monotonic_ms()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clock moves on with the time and never goes back.
    #[test]
    fn the_boot_clock_moves_on_with_the_time() {
        let clock = PhoneClock;
        let first = clock.boot_ms();
        std::thread::sleep(Duration::from_millis(50));
        let second = clock.boot_ms();
        assert!(second - first >= 45, "{first} then {second}");
        assert!(second - first < 60_000, "{first} then {second}");
    }

    /// On each system of the phone app (and of the test hosts), the clock
    /// counts from the start of the device, not from the start of this
    /// process: it is a clock of the OS, not the monotonic clock of Rust.
    #[cfg(any(target_os = "android", target_os = "linux", target_vendor = "apple"))]
    #[test]
    fn the_boot_clock_is_the_clock_of_the_os() {
        let clock = PhoneClock;
        let process = clock.monotonic_ms();
        let boot = clock.boot_ms();
        assert!(
            boot - process > 1_000,
            "the device started more than a second before this test: {boot} against {process}"
        );
    }
}
