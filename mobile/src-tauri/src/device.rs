//! The proof of the user: Face ID, Touch ID, the fingerprint or the PIN of
//! the phone (`docs/design-phone.md`, section 16.1).
//!
//! Only the phone Rust asks, through the biometric plugin. The webview gets
//! no permission of the plugin, so it cannot ask, and it never writes the
//! text of the prompt ([`crate::proof`] writes it).
//!
//! [`Device`] is a trait, so that no test touches a biometric prompt:
//!
//! - [`HostDevice`]: a run of the phone app on a computer, for development,
//!   and the default of a test. It has no lock to ask with, so it never gives
//!   a proof: the app does not lock, and each risky action is refused, with
//!   the sentence [`NO_DEVICE_LOCK`].
//! - `MobileDevice` (only on a phone): the biometric plugin, with the PIN of
//!   the phone as the other way (`allow_device_credential`).
//!
//! Whether the phone has a lock: only one answer of the plugin means "no
//! lock", its explicit `passcodeNotSet`. Each other answer of the status that
//! is not "yes" (also an error) is [`DeviceLock::Unknown`], and the app lock
//! applies to it as to a lock: a phone with a PIN and no fingerprint has a
//! lock. On Android the status of the plugin never says `passcodeNotSet` (it
//! asks only for a fingerprint, and says "not enrolled"), so `MobileDevice`
//! first asks Android itself (`KeyguardManager.isDeviceSecure()`, through
//! [`crate::screen`]). That answer is true for a PIN-only phone too.
//!
//! The answer [`Proof::NoDeviceLock`] of a prompt counts only for that prompt
//! (it unlocks, as in `vibe-code`). The phone never keeps it: the next lock
//! and the next risky action decide again by the status, and ask again when
//! the status is not "no lock". So a phone that gets a PIN later is never
//! left with the app lock off (it fails closed).

use serde::Serialize;

/// The error code of the plugin for a phone with no PIN, pattern or code.
pub const NO_PASSCODE: &str = "passcodeNotSet";

/// The sentence for a risky action on a phone with no lock (design 16.1).
pub const NO_DEVICE_LOCK: &str = "This phone has no screen lock, so the app cannot ask for your confirmation. Set a PIN or a screen lock on the phone first.";

/// Does the phone have a screen lock?
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceLock {
    Set,
    None,
    Unknown,
}

/// The answer of one prompt of the OS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proof {
    /// The user gave the proof.
    Given,
    /// The user refused, cancelled, or the proof failed.
    Refused,
    /// The phone has no lock to ask with.
    NoDeviceLock,
    /// The prompt could not show. The text is for the log, with no secret.
    Failed(String),
}

/// The lock state from the status of the biometric plugin.
pub fn device_lock_of(is_available: bool, error_code: Option<&str>) -> DeviceLock {
    if is_available {
        DeviceLock::Set
    } else if error_code == Some(NO_PASSCODE) {
        DeviceLock::None
    } else {
        DeviceLock::Unknown
    }
}

/// The prompt of the OS, and whether the phone has a lock.
pub trait Device: Send + Sync {
    /// Shows the prompt with `text` and waits for the answer. It blocks: call
    /// it in a blocking task.
    fn confirm(&self, text: &str) -> Proof;
    /// Does the phone have a lock now? It blocks.
    fn lock_state(&self) -> DeviceLock;
}

/// A run on a computer, and the default of the tests: no lock, no prompt.
#[derive(Clone, Copy, Debug, Default)]
pub struct HostDevice;

impl Device for HostDevice {
    fn confirm(&self, _text: &str) -> Proof {
        Proof::NoDeviceLock
    }

    fn lock_state(&self) -> DeviceLock {
        DeviceLock::None
    }
}

/// The biometric plugin of a phone.
#[cfg(mobile)]
pub struct MobileDevice(pub tauri::AppHandle);

#[cfg(mobile)]
fn code_of(error: &tauri_plugin_biometric::Error) -> Option<String> {
    match error {
        tauri_plugin_biometric::Error::PluginInvoke(
            tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response),
        ) => response.code.clone(),
        _ => None,
    }
}

#[cfg(mobile)]
impl Device for MobileDevice {
    fn confirm(&self, text: &str) -> Proof {
        use tauri_plugin_biometric::{AuthOptions, BiometricExt};
        let options = AuthOptions {
            allow_device_credential: true,
            ..AuthOptions::default()
        };
        match self.0.biometric().authenticate(text.to_owned(), options) {
            Ok(()) => Proof::Given,
            Err(error) if code_of(&error).as_deref() == Some(NO_PASSCODE) => Proof::NoDeviceLock,
            Err(error) => {
                // The code of the plugin only: its text can hold the prompt.
                tracing::info!(code = ?code_of(&error), "phone: no proof");
                Proof::Refused
            }
        }
    }

    fn lock_state(&self) -> DeviceLock {
        use tauri_plugin_biometric::BiometricExt;
        // Android: the answer of Android itself, when it comes. Else the
        // status of the plugin (which never says "no lock" on Android).
        #[cfg(target_os = "android")]
        match crate::screen::device_secure(&self.0) {
            Some(true) => return DeviceLock::Set,
            Some(false) => return DeviceLock::None,
            None => {}
        }
        match self.0.biometric().status() {
            Ok(status) => device_lock_of(status.is_available, status.error_code.as_deref()),
            Err(error) => {
                tracing::warn!(code = ?code_of(&error), "phone: the lock state of the phone did not read");
                DeviceLock::Unknown
            }
        }
    }
}

/// A device for tests: a fixed lock state and a list of answers. Only in a
/// debug build, so no release build holds it.
#[cfg(debug_assertions)]
#[derive(Debug)]
pub struct ScriptedDevice {
    lock: std::sync::Mutex<DeviceLock>,
    answers: std::sync::Mutex<std::collections::VecDeque<Proof>>,
    prompts: std::sync::Mutex<Vec<String>>,
}

#[cfg(debug_assertions)]
impl ScriptedDevice {
    /// A phone with `lock` that answers each prompt with the next of
    /// `answers`, then with [`Proof::Refused`].
    pub fn new(lock: DeviceLock, answers: impl IntoIterator<Item = Proof>) -> Self {
        Self {
            lock: std::sync::Mutex::new(lock),
            answers: std::sync::Mutex::new(answers.into_iter().collect()),
            prompts: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The text of each prompt so far.
    pub fn prompts(&self) -> Vec<String> {
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The status gives `lock` from now on.
    pub fn set_lock(&self, lock: DeviceLock) {
        *self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = lock;
    }

    /// Adds answers for the next prompts.
    pub fn answer(&self, answers: impl IntoIterator<Item = Proof>) {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(answers);
    }
}

#[cfg(debug_assertions)]
impl Device for ScriptedDevice {
    fn confirm(&self, text: &str) -> Proof {
        self.prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(text.to_owned());
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .unwrap_or(Proof::Refused)
    }

    fn lock_state(&self) -> DeviceLock {
        *self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_no_passcode_is_no_lock() {
        assert_eq!(device_lock_of(true, None), DeviceLock::Set);
        assert_eq!(device_lock_of(true, Some(NO_PASSCODE)), DeviceLock::Set);
        assert_eq!(device_lock_of(false, Some(NO_PASSCODE)), DeviceLock::None);
        assert_eq!(
            device_lock_of(false, Some("biometryNotEnrolled")),
            DeviceLock::Unknown,
            "a PIN with no fingerprint is still a lock"
        );
        assert_eq!(device_lock_of(false, None), DeviceLock::Unknown);
    }

    #[test]
    fn a_run_on_a_computer_never_gives_a_proof() {
        assert_eq!(HostDevice.confirm("Unlock"), Proof::NoDeviceLock);
        assert_eq!(HostDevice.lock_state(), DeviceLock::None);
    }
}
