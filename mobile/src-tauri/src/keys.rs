//! The key store of the phone app (`docs/design-phone.md`, sections 9.3, 9.4
//! and 20.1).
//!
//! The rule of a key store (make a key only when the store says "none",
//! never replace a key that cannot be read) is in the shared crate,
//! `aichatrooms_remote::identity`. The phone stores only its device key, never
//! the file key of the desktop app.
//!
//! - A **debug build** keeps the key in the file [`DEV_KEY_FILE`] of the data
//!   folder of the app (mode 0600), as the desktop app does. No agent of this
//!   project may touch a key store of the OS, and a debug build never does.
//!   [`FileStore`] exists only with `debug_assertions`.
//! - A **release build on a phone** uses the key store of the OS through
//!   `keyring-core`: the Android Keystore (a key that the Keystore wraps), and
//!   the iOS Keychain with "this device only", so that no backup holds it
//!   (section 20.1). [`OsStore`] exists only on a phone.
//! - A **release build on a computer** has no store: the phone app is for a
//!   phone, and a computer build is only for development.
//!
//! Only [`app_store`] makes the store of the app. The tests use the store in
//! memory of the shared crate.
//!
//! "Start again on this phone" ([`crate::phone::Phone::start_again`]) removes
//! the key with `identity::forget_keys` and empties the list of computers.

use std::path::Path;
use std::sync::Arc;

#[cfg(not(debug_assertions))]
use aichatrooms_remote::identity::StoreFault;
use aichatrooms_remote::identity::{KeyStore, StoreError};

/// The service name of the entry in the key store of the OS.
pub const SERVICE: &str = "dev.aichatrooms.phone";

/// The file of a debug build, in the data folder of the app.
pub const DEV_KEY_FILE: &str = "phone-dev-key";

/// Which store this build uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreKind {
    /// The file in the data folder: only a debug build.
    File,
    /// The key store of the OS: only a release build on a phone.
    Os,
    /// No store: a release build on a computer.
    None,
}

/// The store of this build, by `debug_assertions` and the target alone.
pub const fn store_kind() -> StoreKind {
    if cfg!(debug_assertions) {
        StoreKind::File
    } else if cfg!(any(target_os = "android", target_os = "ios")) {
        StoreKind::Os
    } else {
        StoreKind::None
    }
}

/// The store of the app for the data folder `data_dir`.
///
/// # Errors
///
/// A [`StoreError`] when this build has no store, or when the store of the
/// OS does not open.
pub fn app_store(data_dir: &Path) -> Result<Arc<dyn KeyStore>, StoreError> {
    #[cfg(debug_assertions)]
    {
        Ok(Arc::new(FileStore::new(data_dir.join(DEV_KEY_FILE))))
    }
    #[cfg(all(not(debug_assertions), any(target_os = "android", target_os = "ios")))]
    {
        let _ = data_dir;
        Ok(Arc::new(os_store::OsStore::open()?))
    }
    #[cfg(all(
        not(debug_assertions),
        not(any(target_os = "android", target_os = "ios"))
    ))]
    {
        let _ = data_dir;
        Err(StoreError::new(
            StoreFault::NoStore,
            "a release build of the phone app on a computer has no key store",
        ))
    }
}

#[cfg(debug_assertions)]
pub use file_store::FileStore;

/// Only a debug build has this store. A test of `lib.rs` checks that this
/// `cfg` stays.
#[cfg(debug_assertions)]
mod file_store {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};

    use aichatrooms_remote::hex;
    use aichatrooms_remote::identity::{Entry, KeyStore, StoreError, StoreFault};

    /// The entry in one file, `<entry name> <hex>` on each line.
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

        fn refused(what: &str, error: &std::io::Error) -> StoreError {
            StoreError::new(
                StoreFault::Refused,
                format!(
                    "the key file of this debug build cannot be {what}: {}",
                    error.kind()
                ),
            )
        }

        fn load(&self) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
            let text = match std::fs::read_to_string(&self.path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Vec::new());
                }
                Err(error) => return Err(Self::refused("read", &error)),
            };
            Ok(text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| {
                    let (name, value) = line.split_once(' ').unwrap_or((line, ""));
                    // A value that is not hex keeps its length in bytes, so
                    // that the rule of the shared crate sees an entry that it
                    // cannot use.
                    let bytes =
                        decode_hex(value.trim()).unwrap_or_else(|| value.as_bytes().to_vec());
                    (name.to_owned(), bytes)
                })
                .collect())
        }

        fn save(&self, entries: &[(String, Vec<u8>)]) -> Result<(), StoreError> {
            let mut text = String::new();
            for (name, bytes) in entries {
                text.push_str(name);
                text.push(' ');
                text.push_str(&hex::encode(bytes));
                text.push('\n');
            }
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| Self::refused("written", &error))?;
            }
            let temp = self.path.with_extension("tmp");
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&temp)
                .map_err(|error| Self::refused("written", &error))?;
            file.write_all(text.as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|error| Self::refused("written", &error))?;
            drop(file);
            std::fs::rename(&temp, &self.path).map_err(|error| Self::refused("written", &error))
        }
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
            let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            Ok(self
                .load()?
                .into_iter()
                .find(|(name, _)| name == entry.name())
                .map(|(_, bytes)| bytes))
        }

        fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
            let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            let mut entries = self.load()?;
            entries.retain(|(name, _)| name != entry.name());
            entries.push((entry.name().to_owned(), bytes.to_vec()));
            self.save(&entries)
        }

        fn delete(&self, entry: Entry) -> Result<(), StoreError> {
            let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            let mut entries = self.load()?;
            let before = entries.len();
            entries.retain(|(name, _)| name != entry.name());
            if entries.len() != before {
                self.save(&entries)?;
            }
            Ok(())
        }

        fn name(&self) -> &'static str {
            "the key file of this debug build"
        }
    }
}

/// The key store of the OS on a phone. Only a release build makes one; it
/// cannot be compiled on a computer (section 24: not built here, issue 4.2
/// does the first build).
#[cfg(all(not(debug_assertions), any(target_os = "android", target_os = "ios")))]
mod os_store {
    use std::collections::HashMap;
    use std::sync::Arc;

    use aichatrooms_remote::identity::{Entry, KeyStore, StoreError, StoreFault};
    use keyring_core::Error as KeyError;

    pub struct OsStore {
        store: Arc<keyring_core::CredentialStore>,
    }

    fn fault_of(error: &KeyError) -> StoreFault {
        match error {
            KeyError::NoStorageAccess(_) => StoreFault::Locked,
            KeyError::NoDefaultStore | KeyError::NotSupportedByStore(_) => StoreFault::NoStore,
            _ => StoreFault::Refused,
        }
    }

    fn store_error(error: &KeyError) -> StoreError {
        // The text of the store names the fault of the platform, never the
        // secret.
        StoreError::new(fault_of(error), error.to_string())
    }

    impl OsStore {
        pub fn open() -> Result<Self, StoreError> {
            #[cfg(target_os = "android")]
            let store = android_native_keyring_store::Store::new()
                .map(|store| store as Arc<keyring_core::CredentialStore>);
            #[cfg(target_os = "ios")]
            let store = apple_native_keyring_store::protected::Store::new()
                .map(|store| store as Arc<keyring_core::CredentialStore>);
            store
                .map(|store| Self { store })
                .map_err(|error| store_error(&error))
        }

        fn entry(&self, entry: Entry) -> Result<keyring_core::Entry, StoreError> {
            // iOS: "this device only", so that no backup and no other device
            // holds the key (section 20.1).
            #[cfg(target_os = "ios")]
            let modifiers = HashMap::from([("access-policy", "AfterFirstUnlockThisDeviceOnly")]);
            #[cfg(not(target_os = "ios"))]
            let modifiers: HashMap<&str, &str> = HashMap::new();
            keyring_core::Entry::new_in_store_with_modifiers(
                &self.store,
                super::SERVICE,
                entry.name(),
                &modifiers,
            )
            .map_err(|error| store_error(&error))
        }
    }

    impl KeyStore for OsStore {
        fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
            match self.entry(entry)?.get_secret() {
                Ok(bytes) => Ok(Some(bytes)),
                Err(KeyError::NoEntry) => Ok(None),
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
                Ok(()) | Err(KeyError::NoEntry) => Ok(()),
                Err(error) => Err(store_error(&error)),
            }
        }

        fn name(&self) -> &'static str {
            if cfg!(target_os = "android") {
                "the Android Keystore"
            } else {
                "the iOS Keychain"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use aichatrooms_remote::identity::{self, Entry};

    use super::*;

    #[test]
    fn a_test_build_uses_the_file_and_never_the_key_store_of_the_os() {
        assert_eq!(store_kind(), StoreKind::File);
        let dir = tempfile::tempdir().unwrap();
        let store = app_store(dir.path()).unwrap();
        assert_eq!(store.name(), "the key file of this debug build");
    }

    #[test]
    fn the_key_file_is_private_and_keeps_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path().join(DEV_KEY_FILE));
        let (key, made) = identity::load_or_make_device_key(&store).unwrap();
        assert!(made);
        let (again, made) = identity::load_or_make_device_key(&store).unwrap();
        assert!(!made);
        assert_eq!(key.secret_bytes(), again.secret_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(DEV_KEY_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.delete(Entry::DeviceKey).unwrap();
        assert_eq!(store.read(Entry::DeviceKey).unwrap(), None);
    }

    #[test]
    fn a_key_that_does_not_read_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DEV_KEY_FILE);
        std::fs::write(&path, "device-key 0011\n").unwrap();
        let store = FileStore::new(path.clone());
        assert!(matches!(
            identity::load_or_make_device_key(&store),
            Err(identity::IdentityError::Unreadable { .. })
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "device-key 0011\n");
    }
}
