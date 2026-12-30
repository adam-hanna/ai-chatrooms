//! The app lock (`docs/design-phone.md`, sections 12 and 16.1).
//!
//! On by default. The app starts locked, and locks again after 5 minutes in
//! the background. While it is locked, the phone Rust refuses each command
//! before it leaves the phone, and sends no content to the webview. Only a
//! proof of the user unlocks it ([`Lock::unlock_with`]): no command and no
//! argument of the webview can.
//!
//! The lock applies when the phone has a lock or may have one
//! ([`DeviceLock::Set`] or [`DeviceLock::Unknown`]). A phone with no lock at
//! all has nothing to ask with, so the app does not lock there (as
//! `vibe-code`); each risky action is refused on such a phone (design 16.1).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::device::{DeviceLock, Proof};

/// The time in the background after which the app locks again.
pub const LOCK_AFTER: Duration = Duration::from_secs(5 * 60);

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
    /// When the app went to the background, in milliseconds of the clock.
    away_since: Mutex<Option<i64>>,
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

    /// Unlocks with the answer of the prompt. Only [`Proof::Given`] unlocks.
    /// [`Proof::NoDeviceLock`] unlocks only when the phone says now that it
    /// has no lock: then nothing can give a proof, and the app does not lock
    /// on such a phone at its start either ([`starts_locked`]). `true` when
    /// the app is unlocked after the call.
    pub fn unlock_with(&self, proof: &Proof, device_now: DeviceLock) -> bool {
        let unlocks = match proof {
            Proof::Given => true,
            Proof::NoDeviceLock => device_now == DeviceLock::None,
            Proof::Refused | Proof::Failed(_) => false,
        };
        if unlocks {
            self.locked.store(false, Ordering::SeqCst);
        }
        !self.is_locked()
    }

    /// The app went to the background at `now_ms`.
    pub fn suspended(&self, now_ms: i64) {
        self.front.store(false, Ordering::SeqCst);
        *self
            .away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(now_ms);
    }

    /// The app came to the front at `now_ms`. It locks when it was away for
    /// [`LOCK_AFTER`] or more and the lock applies. `true` when this call
    /// locked it.
    pub fn resumed(&self, now_ms: i64, lock_on: bool, device: DeviceLock) -> bool {
        self.front.store(true, Ordering::SeqCst);
        let away = self
            .away_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let limit = i64::try_from(LOCK_AFTER.as_millis()).unwrap_or(i64::MAX);
        let long = away.is_some_and(|since| now_ms.saturating_sub(since) >= limit);
        long && starts_locked(lock_on, device) && self.lock_now()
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
    fn only_a_proof_unlocks() {
        let lock = Lock::new(true);
        assert_eq!(lock.check(), Err(LOCKED));
        assert!(!lock.unlock_with(&Proof::Refused, DeviceLock::Set));
        assert!(!lock.unlock_with(&Proof::Failed("no window".into()), DeviceLock::Set));
        assert!(
            !lock.unlock_with(&Proof::NoDeviceLock, DeviceLock::Set),
            "the plugin says no lock, the phone says a lock: no unlock"
        );
        assert!(
            !lock.unlock_with(&Proof::NoDeviceLock, DeviceLock::Unknown),
            "not known: no unlock"
        );
        assert!(lock.is_locked());
        assert!(lock.unlock_with(&Proof::Given, DeviceLock::Set));
        assert_eq!(lock.check(), Ok(()));
    }

    #[test]
    fn a_phone_with_no_lock_unlocks_with_no_proof_as_it_starts_with_none() {
        let lock = Lock::new(true);
        assert!(lock.unlock_with(&Proof::NoDeviceLock, DeviceLock::None));
    }

    #[test]
    fn five_minutes_in_the_background_lock_the_app_again() {
        let lock = Lock::new(false);
        let minute = 60_000;
        lock.suspended(0);
        assert!(!lock.is_front());
        assert!(
            !lock.resumed(5 * minute - 1, true, DeviceLock::Set),
            "back in time"
        );
        assert!(lock.is_front());
        assert!(!lock.is_locked());
        lock.suspended(10 * minute);
        assert!(lock.resumed(15 * minute, true, DeviceLock::Set));
        assert!(lock.is_locked());

        let off = Lock::new(false);
        off.suspended(0);
        assert!(
            !off.resumed(60 * minute, false, DeviceLock::Set),
            "the lock is off"
        );
        let none = Lock::new(false);
        none.suspended(0);
        assert!(
            !none.resumed(60 * minute, true, DeviceLock::None),
            "nothing to unlock with"
        );
        let twice = Lock::new(false);
        assert!(
            !twice.resumed(60 * minute, true, DeviceLock::Set),
            "no suspend before"
        );
    }
}
