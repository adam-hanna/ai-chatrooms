//! The app lock (`docs/design-phone.md`, sections 12 and 16.1).
//!
//! On by default. The app starts locked, and locks again after 5 minutes in
//! the background. While it is locked, the phone Rust refuses each command
//! before it leaves the phone, and sends no content to the webview. Only a
//! proof of the user unlocks it ([`Lock::unlock_with`]): no command and no
//! argument of the webview can.
//!
//! At the start the lock applies when the phone has a lock or may have one
//! ([`DeviceLock::Set`] or [`DeviceLock::Unknown`]): a phone with no lock at
//! all has nothing to ask with. After the start no status decides, because a
//! status can be stale (the iOS plugin reads it once, when it loads): each
//! return after [`LOCK_AFTER`] locks when the setting is on, and the prompt of
//! the unlock asks the OS fresh. Its answer "no screen lock" unlocks at that
//! moment (as `vibe-code`); each risky action is refused on such a phone
//! (design 16.1). No
//! answer of the OS can leave the app with no way out: "Start again on this
//! phone" works also while the app is locked. It reloads the webview, removes
//! the notifications and drops each pending answer before it unlocks, so
//! nothing of before is left to protect.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::device::{DeviceLock, Proof};

/// The time in the background after which the app locks again.
pub const LOCK_AFTER: Duration = Duration::from_secs(5 * 60);

/// How far the wall clock may go back, against the boot clock, during a
/// time away before that time counts as long ([`Lock::resumed`]). A step of
/// the network time is a few seconds at most.
pub const WALL_BACK_SLACK: Duration = Duration::from_secs(30);

/// A moment on the two clocks of the phone (`Clock::now_ms` and
/// `Clock::boot_ms` of the shared crate; `crate::clock::PhoneClock` in the
/// app). Only the memory of the process holds it, never a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// Milliseconds of the wall clock. The user and the network can set it.
    pub wall_ms: i64,
    /// Milliseconds of the boot clock: it goes on while the phone sleeps,
    /// it never goes back, and nobody can set it.
    pub boot_ms: i64,
}

impl Moment {
    /// The same time on both clocks (for a test).
    pub const fn both(ms: i64) -> Self {
        Self {
            wall_ms: ms,
            boot_ms: ms,
        }
    }
}

fn millis(time: Duration) -> i64 {
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

/// `true` when the time away from `since` to `now` is [`LOCK_AFTER`] or
/// more (issue 5.1). The boot clock decides: it counts the time while the
/// phone sleeps, and a change of the wall clock does not move it. A boot
/// clock that went back counts as long (it cannot in one start of the
/// phone). The wall clock is a second check: [`LOCK_AFTER`] or more on it
/// also counts as long, and so does a wall clock that went back during the
/// time away by more than [`WALL_BACK_SLACK`] against the boot clock.
fn away_long(since: Moment, now: Moment) -> bool {
    let limit = millis(LOCK_AFTER);
    let wall = now.wall_ms.saturating_sub(since.wall_ms);
    let boot = now.boot_ms.saturating_sub(since.boot_ms);
    boot >= limit
        || boot < 0
        || wall >= limit
        || wall < boot.saturating_sub(millis(WALL_BACK_SLACK))
}

/// The sentence of each command while the app is locked.
pub const LOCKED: &str = "The app is locked. Unlock it first.";

/// The text of the prompt of the OS for the unlock.
pub const UNLOCK_PROMPT: &str = "Unlock AI Chatrooms";

/// Does the app start locked? `lock_on` is the setting (on by default, and
/// on when the settings file does not read).
pub fn starts_locked(lock_on: bool, device: DeviceLock) -> bool {
    lock_on && device != DeviceLock::None
}

/// The lock state of the running app.
#[derive(Debug)]
pub struct Lock {
    locked: AtomicBool,
    /// When the app went to the background, on both clocks.
    away_since: Mutex<Option<Moment>>,
    /// The app is in front (not in the background).
    front: AtomicBool,
}

impl Lock {
    /// The state at the start of the app.
    pub fn new(locked: bool) -> Self {
        Self {
            locked: AtomicBool::new(locked),
            away_since: Mutex::new(None),
            front: AtomicBool::new(true),
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::SeqCst)
    }

    pub fn is_front(&self) -> bool {
        self.front.load(Ordering::SeqCst)
    }

    /// `Ok` only while the app is not locked.
    ///
    /// # Errors
    ///
    /// [`LOCKED`] while the app is locked.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.is_locked() {
            Err(LOCKED)
        } else {
            Ok(())
        }
    }

    /// Locks now. `true` when it was not locked.
    pub fn lock_now(&self) -> bool {
        !self.locked.swap(true, Ordering::SeqCst)
    }

    /// Unlocks with the answer of the prompt. [`Proof::Given`] unlocks.
    /// [`Proof::NoDeviceLock`] unlocks too: the OS says that the phone has no
    /// screen lock, so nothing can give a proof, and the app does not lock on
    /// such a phone at its start either ([`starts_locked`]). Only the OS gives
    /// this answer, and to remove the screen lock a person must know it. On
    /// Android the status of the plugin never says "no lock" (it says
    /// "no fingerprint"), so only the prompt tells it (as `vibe-code` does).
    /// A refused, cancelled or failed prompt keeps the app locked. `true`
    /// when the app is unlocked after the call.
    pub fn unlock_with(&self, proof: &Proof) -> bool {
        let unlocks = match proof {
            Proof::Given | Proof::NoDeviceLock => true,
            Proof::Refused | Proof::Failed(_) => false,
        };
        if unlocks {
            self.locked.store(false, Ordering::SeqCst);
        }
        !self.is_locked()
    }

    /// Unlocks with no proof: only after "Start again on this phone", when
    /// the phone has no key and no computer left, so nothing to protect.
    pub fn unlock_empty(&self) -> bool {
        self.locked.swap(false, Ordering::SeqCst)
    }

    /// The app went to the background at `now`. When it went away before
    /// and no [`Lock::resumed`] took that time, the earlier time stays: a
    /// "back in front" that changed nothing never shortens the time away.
    pub fn suspended(&self, now: Moment) {
        self.front.store(false, Ordering::SeqCst);
        self.away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(now);
    }

    /// The app came to the front at `now`. It locks when it was away for
    /// [`LOCK_AFTER`] or more ([`away_long`]) and the lock setting is on. No
    /// status of the phone decides here: it can be stale. `true` when this
    /// call locked it.
    pub fn resumed(&self, now: Moment, lock_on: bool) -> bool {
        self.front.store(true, Ordering::SeqCst);
        let away = self
            .away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let long = away.is_some_and(|since| away_long(since, now));
        long && lock_on && self.lock_now()
    }

    /// The prompt of the app itself took the app out of the front, and the
    /// user gave the proof in it: the app is in front, and the time of the
    /// prompt is no time away. `true` when a time away was open.
    pub fn prompt_returned(&self) -> bool {
        self.front.store(true, Ordering::SeqCst);
        self.away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some()
    }

    /// A return event that does not end the time away (iOS "will enter
    /// foreground", #646; `crate::returns`): it locks at `now` when the
    /// open time away is long ([`away_long`]) and the lock setting is on, as
    /// [`Lock::resumed`] does. The time away stays open and the app stays
    /// out of the front. `true` when this call locked it.
    pub fn returning(&self, now: Moment, lock_on: bool) -> bool {
        let away = *self
            .away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let long = away.is_some_and(|since| away_long(since, now));
        long && lock_on && self.lock_now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_starts_locked_unless_the_phone_has_nothing_to_unlock_with() {
        assert!(starts_locked(true, DeviceLock::Set));
        assert!(starts_locked(true, DeviceLock::Unknown));
        assert!(!starts_locked(true, DeviceLock::None));
        assert!(
            !starts_locked(false, DeviceLock::Set),
            "the user turned it off"
        );
    }

    #[test]
    fn only_a_proof_or_the_answer_no_screen_lock_unlocks() {
        let lock = Lock::new(true);
        assert_eq!(lock.check(), Err(LOCKED));
        assert!(!lock.unlock_with(&Proof::Refused));
        assert!(!lock.unlock_with(&Proof::Failed("no window".into())));
        assert!(lock.is_locked());
        assert!(lock.unlock_with(&Proof::Given));
        assert_eq!(lock.check(), Ok(()));
    }

    #[test]
    fn a_phone_with_no_screen_lock_unlocks_as_it_starts_with_none() {
        let lock = Lock::new(true);
        assert!(lock.unlock_with(&Proof::NoDeviceLock));
        assert!(!lock.is_locked());
    }

    const MINUTE: i64 = 60_000;

    fn at(ms: i64) -> Moment {
        Moment::both(ms)
    }

    #[test]
    fn five_minutes_in_the_background_lock_the_app_again() {
        let lock = Lock::new(false);
        let minute = MINUTE;
        lock.suspended(at(0));
        assert!(!lock.is_front());
        assert!(!lock.resumed(at(5 * minute - 1), true), "back in time");
        assert!(lock.is_front());
        assert!(!lock.is_locked());
        lock.suspended(at(10 * minute));
        assert!(lock.resumed(at(15 * minute), true));
        assert!(lock.is_locked());

        let off = Lock::new(false);
        off.suspended(at(0));
        assert!(!off.resumed(at(60 * minute), false), "the lock is off");
        let none = Lock::new(false);
        none.suspended(at(0));
        assert!(
            none.resumed(at(60 * minute), true),
            "no status decides after the start: it can be stale"
        );
        let twice = Lock::new(false);
        assert!(!twice.resumed(at(60 * minute), true), "no suspend before");
    }

    /// Issue 5.1: the boot clock decides the time away, and the wall clock
    /// is a second check.
    #[test]
    fn the_time_away_counts_on_both_clocks() {
        let away = |since: Moment, now: Moment| {
            let lock = Lock::new(false);
            lock.suspended(since);
            lock.resumed(now, true)
        };
        let since = Moment {
            wall_ms: 1_000 * MINUTE,
            boot_ms: 7 * MINUTE,
        };
        let after = |wall: i64, boot: i64| Moment {
            wall_ms: since.wall_ms + wall,
            boot_ms: since.boot_ms + boot,
        };
        assert!(away(since, after(6 * MINUTE, 6 * MINUTE)));
        // The phone slept for 6 minutes and the wall clock says 1 minute.
        assert!(away(since, after(MINUTE, 6 * MINUTE)), "the boot clock");
        // The wall clock went back by 9 minutes in a time away of 10 minutes.
        assert!(away(since, after(MINUTE, 10 * MINUTE)), "the boot clock");
        // Only the boot clock says so: 5 minutes and 10 s on it, 4 minutes
        // and 50 s on the wall clock.
        assert!(
            away(since, after(5 * MINUTE - 10_000, 5 * MINUTE + 10_000)),
            "the boot clock alone"
        );
        // The second check of the wall clock: it went back by more than the
        // slack in a short time away, before the start, or it went on by 5
        // minutes.
        assert!(
            away(since, after(MINUTE, 2 * MINUTE)),
            "the wall clock went back by more than the slack"
        );
        assert!(away(since, after(-3 * MINUTE, MINUTE)), "before the start");
        assert!(away(since, after(5 * MINUTE, MINUTE)), "the wall clock");
        // A boot clock that went back counts as long.
        assert!(away(since, after(MINUTE, -1)), "the boot clock went back");
        // A short time away, also with a step of the network time.
        assert!(!away(since, after(4 * MINUTE, 4 * MINUTE)));
        assert!(!away(since, after(MINUTE, MINUTE + 20_000)));
        assert!(!away(since, after(4 * MINUTE, 3 * MINUTE)));
    }

    #[test]
    fn a_second_going_away_keeps_the_first_time() {
        let minute = MINUTE;
        let lock = Lock::new(false);
        lock.suspended(at(0));
        lock.suspended(at(29 * minute));
        assert!(lock.resumed(at(30 * minute), true));
    }

    #[test]
    fn the_prompt_of_the_app_is_no_time_away() {
        let lock = Lock::new(false);
        lock.suspended(at(0));
        assert!(lock.prompt_returned());
        assert!(lock.is_front());
        lock.suspended(at(29 * MINUTE));
        assert!(!lock.resumed(at(30 * MINUTE), true), "one minute away");
        assert!(!lock.prompt_returned(), "nothing open");
    }

    #[test]
    fn a_return_that_does_not_end_the_time_away_keeps_it_open() {
        let minute = 60_000;
        let lock = Lock::new(false);
        lock.suspended(Moment::both(0));
        assert!(
            !lock.returning(Moment::both(minute), true),
            "one minute does not lock"
        );
        assert!(!lock.is_front(), "still out of the front");
        assert!(
            lock.returning(Moment::both(5 * minute), true),
            "the limit locks at once"
        );
        assert!(
            !lock.returning(Moment::both(6 * minute), true),
            "locked once"
        );
        assert!(!lock.is_front());
        let later = Lock::new(false);
        later.suspended(Moment::both(0));
        assert!(!later.returning(Moment::both(minute), true));
        assert!(
            later.resumed(Moment::both(5 * minute), true),
            "the time away is still open"
        );
        let off = Lock::new(false);
        off.suspended(Moment::both(0));
        assert!(
            !off.returning(Moment::both(60 * minute), false),
            "the lock is off"
        );
        assert!(
            !Lock::new(false).returning(Moment::both(60 * minute), true),
            "no time away"
        );
        // A sleep of the phone: only the boot clock moves, and it decides.
        let slept = Lock::new(false);
        slept.suspended(Moment::both(0));
        let after_sleep = Moment {
            wall_ms: minute,
            boot_ms: 6 * minute,
        };
        assert!(slept.returning(after_sleep, true), "the boot clock decides");
    }
}
