//! The key store of the desktop app for the keys of remote access
//! (`docs/design-phone.md`, sections 9.3 and 9.4).
//!
//! The rule of a key store (make a key only when the store says "none",
//! never replace a key that cannot be read) is in the shared crate,
//! `aichatrooms_remote::identity`. This module gives the store of the app:
//!
//! - A **debug build** keeps the two entries in one file of its data
//!   directory, `remote-dev-key` (mode 0600). A dev build has a new signature
//!   at each build, so macOS would ask at each start, and no agent of this
//!   project may touch the key store of the machine. The release build does
//!   not have this code: [`FileStore`] exists only with `debug_assertions`.
//! - A **release build** uses the key store of the OS through `keyring`
//!   ([`OsStore`]): the macOS Keychain, the Windows Credential Manager, or
//!   the Secret Service on Linux.
//!
//! Only [`app_store`] makes the store of the app, and only
//! `remote::settings` calls it, which only `state::start` calls
//! (`tests/remote_settings.rs` checks it). The tests use the store in memory
//! of the shared crate.
//!
//! Each call can wait (macOS can ask the user), so the service calls the
//! store only in a blocking task with no lock held. No text of this module
//! holds a key: a fault names the entry, never its bytes.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aichatrooms_remote::identity::{
    self as shared, DeviceKey, Entry, FileKey, IdentityError, KeyStore, PASSING_TRIES, StoreError,
    StoreFault,
};
use aichatrooms_remote::view::Reason;

/// The service name of the two entries in the key store of the OS. The user
/// name of each entry also names the data directory, so that two data
/// directories never share a key (section 9.4).
pub const SERVICE: &str = "dev.aichatrooms.app.remote";

/// The file of a debug build, in its data directory (section 9.4).
pub const DEV_KEY_FILE: &str = "remote-dev-key";

/// The wait between two tries of a fault that can pass (section 9.4).
pub const PASSING_WAIT: Duration = Duration::from_millis(200);

/// Which store this build uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreKind {
    /// The file in the data directory: only a debug build.
    File,
    /// The key store of the OS: only a release build.
    Os,
}

/// The store of this build, by `debug_assertions` alone. A test checks it
/// with no call of the store.
pub const fn store_kind() -> StoreKind {
    if cfg!(debug_assertions) {
        StoreKind::File
    } else {
        StoreKind::Os
    }
}

/// The key store of the app for the data directory `data_dir`.
///
/// Only `remote::settings` calls it (`state::start`). It does not touch the
/// store: the first read happens when remote access starts.
pub fn app_store(data_dir: &Path) -> Arc<dyn KeyStore> {
    #[cfg(debug_assertions)]
    {
        Arc::new(FileStore::new(data_dir.join(DEV_KEY_FILE)))
    }
    #[cfg(not(debug_assertions))]
    {
        Arc::new(OsStore::new(data_dir))
    }
}

/// The keys of remote access, after a read of the store.
#[derive(Clone, Debug)]
pub struct Keys {
    pub device: DeviceKey,
    pub file: FileKey,
}

/// Reads both keys, and makes each one only when the store says that no
/// entry exists (`make`). A fault that can pass is tried again up to
/// [`PASSING_TRIES`] times. With `make` false, a missing entry is
/// [`Reason::SettingsChanged`]: the file exists, so the key must too.
///
/// # Errors
///
/// The reason for the page (section 9.4). The text of the log line has no
/// key data.
pub fn load_keys(store: &dyn KeyStore, make: bool) -> Result<Keys, Reason> {
    let device = with_tries(|| {
        if make {
            shared::load_or_make_device_key(store).map(|(key, _)| Some(key))
        } else {
            shared::read_device_key(store)
        }
    })?;
    let file = with_tries(|| {
        if make {
            shared::load_or_make_file_key(store).map(|(key, _)| Some(key))
        } else {
            shared::read_file_key(store)
        }
    })?;
    match (device, file) {
        (Some(device), Some(file)) => Ok(Keys { device, file }),
        _ => {
            tracing::warn!("a key of remote access is missing in the key store");
            Err(Reason::SettingsChanged)
        }
    }
}

/// Writes the counter of the file key (section 9.2). It never rewrites the
/// device key.
///
/// # Errors
///
/// The reason for the page.
pub fn write_counter(store: &dyn KeyStore, key: &FileKey, counter: u64) -> Result<FileKey, Reason> {
    with_tries(|| shared::write_counter(store, key, counter))
}

/// Deletes both entries: only "Reset remote access" (section 9.2).
///
/// # Errors
///
/// The reason for the page.
pub fn forget_keys(store: &dyn KeyStore) -> Result<(), Reason> {
    with_tries(|| shared::forget_keys(store))
}

fn with_tries<T>(mut call: impl FnMut() -> Result<T, IdentityError>) -> Result<T, Reason> {
    let mut tries = 0;
    loop {
        tries += 1;
        match call() {
            Ok(value) => return Ok(value),
            Err(IdentityError::Store { entry, error })
                if error.fault.can_pass() && tries < PASSING_TRIES =>
            {
                tracing::info!(
                    entry = entry.name(),
                    tries,
                    "the key store did not answer; remote access tries again"
                );
                std::thread::sleep(PASSING_WAIT);
            }
            Err(error) => {
                tracing::warn!(%error, "the key store of remote access failed");
                return Err(reason_of(&error));
            }
        }
    }
}

/// The reason of an error of the key store, for the page.
pub fn reason_of(error: &IdentityError) -> Reason {
    match error {
        IdentityError::Store { error, .. } => match error.fault {
            StoreFault::Passing => Reason::KeyStoreFailed,
            StoreFault::Locked => Reason::KeyStoreLocked,
            StoreFault::Refused => Reason::KeyStoreRefused,
            StoreFault::NoStore => Reason::NoKeyStore,
        },
        IdentityError::Unreadable { .. } => Reason::KeyUnreadable,
        IdentityError::Random(_) => Reason::KeyStoreFailed,
    }
}

// ---------------------------------------------------------------------------
// The file of a debug build

#[cfg(debug_assertions)]
pub use file_store::FileStore;

/// Only a debug build has this store (section 9.4). `tests/remote_settings.rs`
/// checks that this `cfg` stays.
#[cfg(debug_assertions)]
mod file_store {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};

    use aichatrooms_remote::hex;
    use aichatrooms_remote::identity::{Entry, KeyStore, StoreError, StoreFault};

    use crate::process::platform;

    /// The two entries in one file, `<entry name> <hex>` on each line.
    #[derive(Debug)]
    pub struct FileStore {
        path: PathBuf,
        lock: Mutex<()>,
    }

    impl FileStore {
        pub fn new(path: PathBuf) -> Self {
            Self {
                path,
                lock: Mutex::new(()),
            }
        }

        fn refused(&self, what: &str, error: &std::io::Error) -> StoreError {
            StoreError::new(
                StoreFault::Refused,
                format!("the key file of this debug build cannot be {what}: {error}"),
            )
        }

        fn load(&self) -> Result<BTreeMap<String, Vec<u8>>, StoreError> {
            let text = match std::fs::read_to_string(&self.path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(BTreeMap::new());
                }
                Err(error) => return Err(self.refused("read", &error)),
            };
            let mut entries = BTreeMap::new();
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                let (name, value) = line.split_once(' ').unwrap_or((line, ""));
                // A value that is not hex keeps its length in bytes, so that
                // the rule of the shared crate sees an entry it cannot use.
                let bytes = decode_hex(value.trim()).unwrap_or_else(|| value.as_bytes().to_vec());
                entries.insert(name.to_owned(), bytes);
            }
            Ok(entries)
        }

        fn save(&self, entries: &BTreeMap<String, Vec<u8>>) -> Result<(), StoreError> {
            let mut text = String::new();
            for (name, bytes) in entries {
                text.push_str(name);
                text.push(' ');
                text.push_str(&hex::encode(bytes));
                text.push('\n');
            }
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| self.refused("written", &error))?;
            }
            let temp = temp_path(&self.path);
            platform::write_private_file(&temp, text.as_bytes())
                .map_err(|error| self.refused("written", &error))?;
            std::fs::rename(&temp, &self.path).map_err(|error| self.refused("written", &error))
        }
    }

    fn temp_path(path: &Path) -> PathBuf {
        let mut name = path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        path.with_file_name(name)
    }

    fn decode_hex(text: &str) -> Option<Vec<u8>> {
        if !text.len().is_multiple_of(2) {
            return None;
        }
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok())
            .collect()
    }

    impl KeyStore for FileStore {
        fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
            let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(self.load()?.remove(entry.name()))
        }

        fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
            let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            let mut entries = self.load()?;
            entries.insert(entry.name().to_owned(), bytes.to_vec());
            self.save(&entries)
        }

        fn delete(&self, entry: Entry) -> Result<(), StoreError> {
            let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            let mut entries = self.load()?;
            if entries.remove(entry.name()).is_some() {
                self.save(&entries)?;
            }
            Ok(())
        }

        fn name(&self) -> &'static str {
            "the key file of this debug build"
        }
    }
}

// ---------------------------------------------------------------------------
// The key store of the OS (a release build)

/// The key store of the OS, through `keyring` (section 9.4). Only a release
/// build makes one ([`app_store`]); a debug build compiles it, so that the
/// lint checks it, and never calls it.
#[cfg_attr(debug_assertions, allow(dead_code))]
pub struct OsStore {
    user_prefix: String,
}

#[cfg_attr(debug_assertions, allow(dead_code))]
impl OsStore {
    /// The store of the data directory `data_dir`.
    pub fn new(data_dir: &Path) -> Self {
        // The data directory goes into the user name as a hash, so that the
        // entry shows no path in the key store of the OS.
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(data_dir.to_string_lossy().as_bytes());
        let tag = aichatrooms_remote::hex::encode(digest.get(..8).unwrap_or_default());
        Self {
            user_prefix: format!("data-{tag}"),
        }
    }

    fn entry(&self, entry: Entry) -> Result<keyring::Entry, StoreError> {
        keyring::Entry::new(SERVICE, &format!("{}-{}", self.user_prefix, entry.name()))
            .map_err(|error| store_error(&error))
    }
}

#[cfg_attr(debug_assertions, allow(dead_code))]
fn store_error(error: &keyring::Error) -> StoreError {
    // The text of `keyring` names the fault of the platform, never the secret.
    StoreError::new(fault_of(error, std::env::consts::OS), error.to_string())
}

/// The fault of an error of `keyring` 4.2 on the OS `os` (the table of
/// section 9.4, read in the source of the stores of `keyring` 4.2:
/// `apple-native-keyring-store` 1.0.3, `windows-native-keyring-store`
/// 1.1.0, `zbus-secret-service-keyring-store` 1.0.1).
///
/// On macOS the store gives `PlatformFailure` for each code that it does
/// not know, also for "Deny" in the keychain panel (`errSecUserCanceled`,
/// `errSecAuthFailed`) and for `errSecInteractionNotAllowed`. A refusal of
/// the user is final until "Try again" (section 9.4): so on macOS it is
/// [`StoreFault::Refused`], which is not tried again, and one "Deny" gives
/// one panel. On Windows and Linux no panel comes from `PlatformFailure`
/// (Linux gives `NoStorageAccess` for a dismissed prompt), so it can pass.
#[cfg_attr(debug_assertions, allow(dead_code))]
fn fault_of(error: &keyring::Error, os: &str) -> StoreFault {
    use keyring::Error as E;
    match error {
        E::NoStorageAccess(_) => StoreFault::Locked,
        E::NoDefaultStore | E::NotSupportedByStore(_) => StoreFault::NoStore,
        E::PlatformFailure(_) if os == "macos" => StoreFault::Refused,
        E::PlatformFailure(_) => StoreFault::Passing,
        _ => StoreFault::Refused,
    }
}

impl KeyStore for OsStore {
    fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
        match self.entry(entry)?.get_secret() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(store_error(&error)),
        }
    }

    fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
        self.entry(entry)?
            .set_secret(bytes)
            .map_err(|error| store_error(&error))
    }

    fn delete(&self, entry: Entry) -> Result<(), StoreError> {
        match self.entry(entry)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(store_error(&error)),
        }
    }

    fn name(&self) -> &'static str {
        "the key store of the OS"
    }
}

impl std::fmt::Debug for OsStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OsStore")
    }
}

/// A fault of a store with a fixed text, for the stand-ins of the tests.
pub fn fault(fault: StoreFault) -> StoreError {
    StoreError::new(fault, "a fault of the test store")
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::identity::MemoryStore;

    use super::*;

    fn platform_failure() -> keyring::Error {
        keyring::Error::PlatformFailure(Box::new(std::io::Error::other("a fault")))
    }

    /// The table of section 9.4, with errors made in the test: no key store
    /// is touched.
    #[test]
    fn the_faults_of_keyring_follow_the_table_of_section_9_4() {
        for os in ["macos", "windows", "linux"] {
            let locked = keyring::Error::NoStorageAccess(Box::new(std::io::Error::other("locked")));
            assert_eq!(fault_of(&locked, os), StoreFault::Locked, "{os}");
            assert_eq!(
                fault_of(&keyring::Error::NoDefaultStore, os),
                StoreFault::NoStore,
                "{os}"
            );
            assert_eq!(
                fault_of(&keyring::Error::NotSupportedByStore("x".into()), os),
                StoreFault::NoStore,
                "{os}"
            );
            assert_eq!(
                fault_of(&keyring::Error::BadEncoding(Vec::new()), os),
                StoreFault::Refused,
                "{os}"
            );
        }
        // A "Deny" of the macOS keychain is a platform failure: final.
        assert_eq!(fault_of(&platform_failure(), "macos"), StoreFault::Refused);
        assert!(!fault_of(&platform_failure(), "macos").can_pass());
        assert_eq!(
            fault_of(&platform_failure(), "windows"),
            StoreFault::Passing
        );
        assert_eq!(fault_of(&platform_failure(), "linux"), StoreFault::Passing);
    }

    /// A store that counts its reads and fails each one with `fault`.
    struct Counting {
        fault: StoreFault,
        reads: std::sync::atomic::AtomicUsize,
    }

    impl KeyStore for Counting {
        fn read(&self, _entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(fault(self.fault))
        }
        fn write(&self, _entry: Entry, _bytes: &[u8]) -> Result<(), StoreError> {
            Err(fault(self.fault))
        }
        fn delete(&self, _entry: Entry) -> Result<(), StoreError> {
            Err(fault(self.fault))
        }
        fn name(&self) -> &'static str {
            "a counting test store"
        }
    }

    /// A refusal is asked one time (one panel on macOS) and ends as
    /// "refused"; only a fault that can pass is tried again.
    #[test]
    fn a_refusal_is_not_tried_again_and_a_passing_fault_is() {
        let refused = Counting {
            fault: StoreFault::Refused,
            reads: 0.into(),
        };
        assert_eq!(
            load_keys(&refused, false).unwrap_err(),
            Reason::KeyStoreRefused
        );
        assert_eq!(refused.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        let passing = Counting {
            fault: StoreFault::Passing,
            reads: 0.into(),
        };
        assert_eq!(
            load_keys(&passing, false).unwrap_err(),
            Reason::KeyStoreFailed
        );
        assert_eq!(
            passing.reads.load(std::sync::atomic::Ordering::SeqCst),
            PASSING_TRIES as usize
        );
    }

    #[test]
    fn the_store_of_this_build_follows_debug_assertions_alone() {
        if cfg!(debug_assertions) {
            assert_eq!(store_kind(), StoreKind::File);
        } else {
            assert_eq!(store_kind(), StoreKind::Os);
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_file_store_keeps_each_entry_and_never_mixes_them() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join(DEV_KEY_FILE));
        assert_eq!(store.read(Entry::DeviceKey).unwrap(), None);
        let keys = load_keys(&store, true).unwrap();
        let again = load_keys(&store, false).unwrap();
        assert_eq!(keys.device, again.device);
        assert_eq!(keys.file, again.file);
        write_counter(&store, &keys.file, 7).unwrap();
        let after = load_keys(&store, false).unwrap();
        assert_eq!(after.file.counter, 7);
        assert_eq!(after.device, keys.device);
        forget_keys(&store).unwrap();
        assert_eq!(store.read(Entry::FileKey).unwrap(), None);
    }

    #[test]
    fn a_fault_that_can_pass_is_tried_five_times_then_named() {
        let store = MemoryStore::new();
        store.fail_reads(Some(fault(StoreFault::Passing)));
        assert_eq!(load_keys(&store, true).unwrap_err(), Reason::KeyStoreFailed);
        store.fail_reads(Some(fault(StoreFault::Refused)));
        assert_eq!(
            load_keys(&store, true).unwrap_err(),
            Reason::KeyStoreRefused
        );
        store.fail_reads(Some(fault(StoreFault::Locked)));
        assert_eq!(load_keys(&store, true).unwrap_err(), Reason::KeyStoreLocked);
        store.fail_reads(Some(fault(StoreFault::NoStore)));
        assert_eq!(load_keys(&store, true).unwrap_err(), Reason::NoKeyStore);
        assert_eq!(PASSING_TRIES, 5);
    }

    #[test]
    fn a_key_that_cannot_be_read_is_never_replaced() {
        let store = MemoryStore::new();
        store.put(Entry::DeviceKey, &[1, 2, 3]);
        assert_eq!(load_keys(&store, true).unwrap_err(), Reason::KeyUnreadable);
        assert_eq!(store.get(Entry::DeviceKey).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn with_no_make_a_missing_key_is_a_changed_file() {
        let store = MemoryStore::new();
        assert_eq!(
            load_keys(&store, false).unwrap_err(),
            Reason::SettingsChanged
        );
        assert_eq!(store.writes(Entry::DeviceKey), 0);
    }
}
