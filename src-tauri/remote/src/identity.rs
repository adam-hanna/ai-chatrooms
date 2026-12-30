//! The key store and its rule (`docs/design-phone.md`, sections 9.3 and
//! 9.4).
//!
//! The desktop app keeps two entries in the key store of the OS for each data
//! directory: its device key, and the key that checks `remote.json` with its
//! counter. The phone app keeps its device key. The public half of a device
//! key is the endpoint ID, so **a new key is a new device** for each device
//! that paired with it. Thus the rule is the same on both sides:
//!
//! - Make a key only when the store says, with no error, that no entry
//!   exists.
//! - A store that is locked, not there or refuses gives an error, never a
//!   new key. An entry that the app cannot read (another length) is an error
//!   too, and the app never writes over it: that would end each pairing in
//!   silence. Only an action of the user replaces it ("Reset remote access",
//!   "Start again on this phone").
//! - A write of the counter never writes the device key: they are two
//!   entries.
//!
//! These keys are the one exception to "the app stores no credentials"
//! (`AGENTS.md`; owner decision 4 of 29 December 2026). The app never logs,
//! shows or exports them, and never gives them to a child process. `Debug`
//! of each type here hides the key bytes. Each app implements [`KeyStore`]
//! for the store of its OS. Tests use [`MemoryStore`] (feature
//! `test-support`), never the key store of the machine.

use std::fmt;

/// The bytes of a key.
pub const KEY_BYTES: usize = 32;

/// The bytes of the entry [`Entry::FileKey`]: the key, then the counter
/// (8 bytes, big endian).
pub const FILE_ENTRY_BYTES: usize = KEY_BYTES + 8;

/// A failure that can pass is tried at most this many times (section 9.4).
pub const PASSING_TRIES: u32 = 5;

/// One entry of the key store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Entry {
    /// The device key: the secret half of the endpoint ID.
    DeviceKey,
    /// The desktop app only: the key of the check of `remote.json`, with the
    /// counter (section 9.2).
    FileKey,
}

impl Entry {
    /// The name of the entry in the store and in the log.
    pub const fn name(self) -> &'static str {
        match self {
            Self::DeviceKey => "device-key",
            Self::FileKey => "file-key",
        }
    }
}

/// The kind of a failure of the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreFault {
    /// The service did not answer, or failed for a reason that can pass.
    /// Try again, at most [`PASSING_TRIES`] times.
    Passing,
    /// The store is locked.
    Locked,
    /// The user refused the access. Final until the user selects "Try
    /// again".
    Refused,
    /// This system has no store (for example Linux with no Secret Service).
    NoStore,
}

impl StoreFault {
    /// `true` when a new try can succeed with no action of the user.
    pub const fn can_pass(self) -> bool {
        matches!(self, Self::Passing)
    }
}

/// A failure of the store. `detail` is the text of the OS. It never holds
/// key data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreError {
    pub fault: StoreFault,
    pub detail: String,
}

impl StoreError {
    pub fn new(fault: StoreFault, detail: impl Into<String>) -> Self {
        Self {
            fault,
            detail: detail.into(),
        }
    }
}

/// The key store of an OS, or a store in memory for tests.
///
/// The functions block: an app calls them in a blocking task with no lock
/// held (section 9.4).
pub trait KeyStore: Send + Sync {
    /// The bytes of the entry, `None` when the store says that it has no
    /// such entry.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the store cannot say.
    fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError>;

    /// Writes the entry, and replaces its old bytes.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the store does not write it.
    fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError>;

    /// Removes the entry. No entry is not an error.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the store does not remove it.
    fn delete(&self, entry: Entry) -> Result<(), StoreError>;

    /// The name of the store in a sentence, for example "the macOS
    /// Keychain".
    fn name(&self) -> &'static str;
}

/// Why the app has no key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityError {
    /// The store failed. No key was made.
    Store { entry: Entry, error: StoreError },
    /// The entry has another length. The app does not use it and does not
    /// replace it.
    Unreadable { entry: Entry, len: usize },
    /// The random source of the OS failed.
    Random(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store { entry, error } => write!(
                f,
                "the key store failed for the entry {} ({:?}): {}",
                entry.name(),
                error.fault,
                error.detail
            ),
            Self::Unreadable { entry, len } => write!(
                f,
                "the entry {} has {len} bytes, so it cannot be used, and the app does not replace it",
                entry.name()
            ),
            Self::Random(detail) => write!(f, "the random source of the OS failed: {detail}"),
        }
    }
}

impl std::error::Error for IdentityError {}

/// The secret device key. `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceKey([u8; KEY_BYTES]);

impl DeviceKey {
    pub const fn from_bytes(bytes: [u8; KEY_BYTES]) -> Self {
        Self(bytes)
    }

    /// The secret bytes, for the endpoint only. Never log them.
    pub const fn secret_bytes(&self) -> &[u8; KEY_BYTES] {
        &self.0
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceKey(..)")
    }
}

/// The key of the check of `remote.json` and the counter. `Debug` does not
/// show the key.
#[derive(Clone, PartialEq, Eq)]
pub struct FileKey {
    key: [u8; KEY_BYTES],
    /// The counter of the last write of `remote.json` (section 9.2).
    pub counter: u64,
}

impl FileKey {
    pub const fn new(key: [u8; KEY_BYTES], counter: u64) -> Self {
        Self { key, counter }
    }

    /// The secret bytes, for the HMAC only. Never log them.
    pub const fn secret_bytes(&self) -> &[u8; KEY_BYTES] {
        &self.key
    }

    fn to_entry(&self) -> [u8; FILE_ENTRY_BYTES] {
        let mut bytes = [0u8; FILE_ENTRY_BYTES];
        let (key, counter) = bytes.split_at_mut(KEY_BYTES);
        key.copy_from_slice(&self.key);
        counter.copy_from_slice(&self.counter.to_be_bytes());
        bytes
    }

    fn from_entry(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; FILE_ENTRY_BYTES] = bytes.try_into().ok()?;
        let (key, counter) = bytes.split_first_chunk::<KEY_BYTES>()?;
        let counter: [u8; 8] = counter.try_into().ok()?;
        Some(Self {
            key: *key,
            counter: u64::from_be_bytes(counter),
        })
    }
}

impl fmt::Debug for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileKey")
            .field("counter", &self.counter)
            .finish_non_exhaustive()
    }
}

/// `true` when the key was made by this call, `false` when it was there.
pub type Made = bool;

fn store_error(entry: Entry) -> impl FnOnce(StoreError) -> IdentityError {
    move |error| IdentityError::Store { entry, error }
}

fn new_key() -> Result<[u8; KEY_BYTES], IdentityError> {
    let mut key = [0u8; KEY_BYTES];
    getrandom::fill(&mut key).map_err(|error| IdentityError::Random(error.to_string()))?;
    Ok(key)
}

/// The device key, or `None` when the store has none. Never makes one.
///
/// # Errors
///
/// Returns an [`IdentityError`] when the store fails or the entry cannot be
/// read.
pub fn read_device_key(store: &dyn KeyStore) -> Result<Option<DeviceKey>, IdentityError> {
    let entry = Entry::DeviceKey;
    let Some(bytes) = store.read(entry).map_err(store_error(entry))? else {
        return Ok(None);
    };
    let key: [u8; KEY_BYTES] =
        bytes
            .as_slice()
            .try_into()
            .map_err(|_| IdentityError::Unreadable {
                entry,
                len: bytes.len(),
            })?;
    Ok(Some(DeviceKey(key)))
}

/// The device key. The function makes and writes a new one only when the
/// store says, with no error, that it has none.
///
/// # Errors
///
/// Returns an [`IdentityError`], and writes nothing, when the store fails or
/// the entry cannot be read.
pub fn load_or_make_device_key(store: &dyn KeyStore) -> Result<(DeviceKey, Made), IdentityError> {
    if let Some(key) = read_device_key(store)? {
        return Ok((key, false));
    }
    let key = DeviceKey(new_key()?);
    store
        .write(Entry::DeviceKey, key.secret_bytes())
        .map_err(store_error(Entry::DeviceKey))?;
    Ok((key, true))
}

/// The key of the check and its counter, or `None` when the store has none.
///
/// # Errors
///
/// Returns an [`IdentityError`] when the store fails or the entry cannot be
/// read.
pub fn read_file_key(store: &dyn KeyStore) -> Result<Option<FileKey>, IdentityError> {
    let entry = Entry::FileKey;
    let Some(bytes) = store.read(entry).map_err(store_error(entry))? else {
        return Ok(None);
    };
    FileKey::from_entry(&bytes)
        .map(Some)
        .ok_or(IdentityError::Unreadable {
            entry,
            len: bytes.len(),
        })
}

/// The key of the check. A new one starts with the counter 0, only when the
/// store says, with no error, that it has none.
///
/// # Errors
///
/// Returns an [`IdentityError`], and writes nothing, when the store fails or
/// the entry cannot be read.
pub fn load_or_make_file_key(store: &dyn KeyStore) -> Result<(FileKey, Made), IdentityError> {
    if let Some(key) = read_file_key(store)? {
        return Ok((key, false));
    }
    let key = FileKey::new(new_key()?, 0);
    store
        .write(Entry::FileKey, &key.to_entry())
        .map_err(store_error(Entry::FileKey))?;
    Ok((key, true))
}

/// Writes a new counter next to the key of the check. It writes only the
/// entry [`Entry::FileKey`], never the device key.
///
/// # Errors
///
/// Returns an [`IdentityError`] when the store does not write it.
pub fn write_counter(
    store: &dyn KeyStore,
    key: &FileKey,
    counter: u64,
) -> Result<FileKey, IdentityError> {
    let next = FileKey::new(key.key, counter);
    store
        .write(Entry::FileKey, &next.to_entry())
        .map_err(store_error(Entry::FileKey))?;
    Ok(next)
}

/// Removes both entries. Only an action of the user calls it: "Reset remote
/// access" at the computer, "Start again on this phone" on the phone. Each
/// paired device must pair again after it.
///
/// # Errors
///
/// Returns an [`IdentityError`] when the store does not remove an entry.
pub fn forget_keys(store: &dyn KeyStore) -> Result<(), IdentityError> {
    for entry in [Entry::DeviceKey, Entry::FileKey] {
        store.delete(entry).map_err(store_error(entry))?;
    }
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
pub use memory::MemoryStore;

#[cfg(any(test, feature = "test-support"))]
mod memory {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::{Entry, KeyStore, StoreError};

    #[derive(Default)]
    struct State {
        entries: BTreeMap<Entry, Vec<u8>>,
        read_error: Option<StoreError>,
        write_error: Option<StoreError>,
        writes: BTreeMap<Entry, usize>,
    }

    /// A key store in memory, for tests only (feature `test-support`). It
    /// counts the writes of each entry and can fail on purpose.
    #[derive(Default)]
    pub struct MemoryStore {
        state: Mutex<State>,
    }

    impl MemoryStore {
        pub fn new() -> Self {
            Self::default()
        }

        fn state(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Puts bytes in an entry, as an earlier run of the app did.
        pub fn put(&self, entry: Entry, bytes: &[u8]) {
            self.state().entries.insert(entry, bytes.to_vec());
        }

        /// The bytes of an entry.
        pub fn get(&self, entry: Entry) -> Option<Vec<u8>> {
            self.state().entries.get(&entry).cloned()
        }

        /// Each read fails with this error, until `None`.
        pub fn fail_reads(&self, error: Option<StoreError>) {
            self.state().read_error = error;
        }

        /// Each write and delete fails with this error, until `None`.
        pub fn fail_writes(&self, error: Option<StoreError>) {
            self.state().write_error = error;
        }

        /// The count of writes of an entry.
        pub fn writes(&self, entry: Entry) -> usize {
            self.state().writes.get(&entry).copied().unwrap_or_default()
        }
    }

    impl KeyStore for MemoryStore {
        fn read(&self, entry: Entry) -> Result<Option<Vec<u8>>, StoreError> {
            let state = self.state();
            match &state.read_error {
                Some(error) => Err(error.clone()),
                None => Ok(state.entries.get(&entry).cloned()),
            }
        }

        fn write(&self, entry: Entry, bytes: &[u8]) -> Result<(), StoreError> {
            let mut state = self.state();
            if let Some(error) = &state.write_error {
                return Err(error.clone());
            }
            *state.writes.entry(entry).or_default() += 1;
            state.entries.insert(entry, bytes.to_vec());
            Ok(())
        }

        fn delete(&self, entry: Entry) -> Result<(), StoreError> {
            let mut state = self.state();
            if let Some(error) = &state.write_error {
                return Err(error.clone());
            }
            state.entries.remove(&entry);
            Ok(())
        }

        fn name(&self) -> &'static str {
            "the store in memory"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passing() -> StoreError {
        StoreError::new(StoreFault::Passing, "the service did not answer")
    }

    #[test]
    fn a_device_key_is_made_once_and_read_back() {
        let store = MemoryStore::new();
        assert_eq!(read_device_key(&store), Ok(None));
        assert_eq!(store.writes(Entry::DeviceKey), 0);
        let (made, new) = load_or_make_device_key(&store).unwrap();
        assert!(new);
        let (again, new) = load_or_make_device_key(&store).unwrap();
        assert!(!new);
        assert_eq!(made, again);
        assert_eq!(store.writes(Entry::DeviceKey), 1);
        assert_ne!(made.secret_bytes(), &[0; KEY_BYTES]);
    }

    #[test]
    fn a_store_that_fails_gives_an_error_and_no_new_key() {
        for fault in [
            StoreFault::Passing,
            StoreFault::Locked,
            StoreFault::Refused,
            StoreFault::NoStore,
        ] {
            let store = MemoryStore::new();
            store.fail_reads(Some(StoreError::new(fault, "no")));
            let error = load_or_make_device_key(&store).unwrap_err();
            assert!(
                matches!(&error, IdentityError::Store { entry: Entry::DeviceKey, error } if error.fault == fault),
                "{error:?}"
            );
            assert!(load_or_make_file_key(&store).is_err());
            assert_eq!(store.writes(Entry::DeviceKey), 0);
            assert_eq!(store.writes(Entry::FileKey), 0);
        }
        assert!(StoreFault::Passing.can_pass());
        assert!(!StoreFault::Refused.can_pass());
    }

    #[test]
    fn an_entry_that_cannot_be_read_is_never_replaced() {
        let store = MemoryStore::new();
        store.put(Entry::DeviceKey, &[1, 2, 3]);
        store.put(Entry::FileKey, &[4; KEY_BYTES]);
        assert_eq!(
            load_or_make_device_key(&store).unwrap_err(),
            IdentityError::Unreadable {
                entry: Entry::DeviceKey,
                len: 3
            }
        );
        assert_eq!(
            load_or_make_file_key(&store).unwrap_err(),
            IdentityError::Unreadable {
                entry: Entry::FileKey,
                len: KEY_BYTES
            }
        );
        assert_eq!(store.get(Entry::DeviceKey), Some(vec![1, 2, 3]));
        assert_eq!(store.writes(Entry::DeviceKey), 0);
        assert_eq!(store.writes(Entry::FileKey), 0);
    }

    #[test]
    fn a_failed_write_gives_an_error() {
        let store = MemoryStore::new();
        store.fail_writes(Some(passing()));
        assert!(matches!(
            load_or_make_device_key(&store),
            Err(IdentityError::Store {
                entry: Entry::DeviceKey,
                ..
            })
        ));
        assert_eq!(store.get(Entry::DeviceKey), None);
    }

    #[test]
    fn a_write_of_the_counter_never_writes_the_device_key() {
        let store = MemoryStore::new();
        let (device, _) = load_or_make_device_key(&store).unwrap();
        let (file, new) = load_or_make_file_key(&store).unwrap();
        assert!(new);
        assert_eq!(file.counter, 0);
        let next = write_counter(&store, &file, 7).unwrap();
        assert_eq!(next.counter, 7);
        assert_eq!(next.secret_bytes(), file.secret_bytes());
        assert_eq!(read_file_key(&store), Ok(Some(next)));
        assert_eq!(store.writes(Entry::DeviceKey), 1);
        assert_eq!(store.writes(Entry::FileKey), 2);
        assert_eq!(read_device_key(&store), Ok(Some(device)));
    }

    #[test]
    fn forget_removes_both_entries_and_a_new_key_is_another_device() {
        let store = MemoryStore::new();
        let (old, _) = load_or_make_device_key(&store).unwrap();
        load_or_make_file_key(&store).unwrap();
        forget_keys(&store).unwrap();
        assert_eq!(read_device_key(&store), Ok(None));
        assert_eq!(read_file_key(&store), Ok(None));
        let (new, made) = load_or_make_device_key(&store).unwrap();
        assert!(made);
        assert_ne!(old, new);
    }

    #[test]
    fn debug_hides_the_keys() {
        let device = DeviceKey::from_bytes([0xab; KEY_BYTES]);
        let file = FileKey::new([0xcd; KEY_BYTES], 3);
        let shown = format!("{device:?} {file:?}");
        assert!(!shown.contains("171") && !shown.contains("205"), "{shown}");
        assert!(
            !shown.to_lowercase().contains("abab") && !shown.contains("cdcd"),
            "{shown}"
        );
        assert!(shown.contains("counter: 3"), "{shown}");
    }
}
