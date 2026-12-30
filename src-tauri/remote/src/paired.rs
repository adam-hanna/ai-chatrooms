//! The list of computers of a phone (`docs/design-phone.md`, sections 2 and
//! 8.1, step 6): one file that the phone app owns.
//!
//! An entry holds what the phone needs to dial a computer again and to name
//! it: the public key of the computer, the relay as a hint, the name of the
//! computer, the name that the person gave it, and two times. **Never the
//! pairing secret, the pairing key or the public pairing key**: they end with
//! the pairing, and nothing after the pairing needs them (section 8.1). The
//! device key of the phone is only in the key store of the OS (section 9.3),
//! never here. No room, message or transcript is in this file (R2).
//!
//! The rules:
//!
//! - **A file that cannot be read is never written over.** A missing file is
//!   an empty list. A file that cannot be read is an error, and each write
//!   refuses on it: an empty list written over it would remove each computer.
//! - **A write is a new file and a rename**, so a crash leaves the old list or
//!   the new one, never a part of one.
//! - **Each read, change and write holds one lock.** So a "last seen" and a
//!   removal at the same time cannot bring back a removed computer. Keep one
//!   [`PairedList`] for each file, behind an `Arc`.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::hex::{self, HexError};
use crate::pairing::{KEY_BYTES, short_key};

/// The name of the file in the data folder of the phone app.
pub const FILE: &str = "paired-computers.json";

/// The version of the file.
const VERSION: u32 = 1;

/// The largest file that the phone reads. A larger file cannot be read (and
/// so is never written over): a list of real computers is a few KiB.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// One paired computer. Its `Debug` shows only the short key of the
/// computer (section 10: no full key in a log above debug).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerEntry {
    /// The public key of the computer (its endpoint ID), 64 lowercase hex
    /// characters. The key that the pairing connection proved.
    pub key: String,
    /// The relay of the computer when the phone last heard of it: a hint for
    /// the first dial, then the lookup (section 7.4).
    pub relay: Option<String>,
    /// The name of the computer, as it said it in the pairing.
    pub computer_name: Option<String>,
    /// The name that the person gave it on this phone. Never sent.
    pub name: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub paired_at: i64,
    /// Milliseconds since the Unix epoch, of the last Welcome.
    pub last_seen: Option<i64>,
}

/// The first characters of a key in hex, for a `Debug`.
fn short_hex(key: &str) -> &str {
    key.get(..8).unwrap_or(key)
}

impl fmt::Debug for ComputerEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComputerEntry")
            .field("key", &short_hex(&self.key))
            .field("relay", &self.relay)
            .field("computer_name", &self.computer_name)
            .field("name", &self.name)
            .field("paired_at", &self.paired_at)
            .field("last_seen", &self.last_seen)
            .finish()
    }
}

impl ComputerEntry {
    /// The public key as bytes.
    ///
    /// # Errors
    ///
    /// Returns a [`HexError`] when the key is not 32 bytes of hex. A list
    /// with such an entry does not read, so this occurs only for an entry
    /// that did not come from a [`PairedList`].
    pub fn key_bytes(&self) -> Result<[u8; KEY_BYTES], HexError> {
        hex::decode(&self.key)
    }

    /// The name that the phone shows: the name of the person, else the name
    /// of the computer, else the short key.
    pub fn called(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.computer_name.clone())
            .or_else(|| self.key_bytes().ok().map(|key| short_key(&key)))
            .unwrap_or_default()
    }
}

/// The whole list.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedFile {
    pub computers: Vec<ComputerEntry>,
    /// The key of the computer that the phone opened last. Only a paired
    /// computer can be current.
    pub current: Option<String>,
}

impl fmt::Debug for PairedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairedFile")
            .field("computers", &self.computers)
            .field("current", &self.current.as_deref().map(short_hex))
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
struct OnDisk {
    version: u32,
    #[serde(flatten)]
    file: PairedFile,
}

/// Why the list could not be read or written. No path and no content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListError {
    /// The file is there and cannot be read. Nothing writes over it.
    Unreadable(String),
    /// The file could not be written. The old file stays.
    NotWritten(String),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "the list of computers cannot be read: {why}"),
            Self::NotWritten(why) => write!(f, "the list of computers was not written: {why}"),
        }
    }
}

impl std::error::Error for ListError {}

/// The list in one file. One for each file, shared.
#[derive(Debug)]
pub struct PairedList {
    path: PathBuf,
    lock: Mutex<()>,
}

impl PairedList {
    /// The list in the file `path`.
    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    /// The list in the data folder of the phone app.
    pub fn in_dir(dir: &Path) -> Self {
        Self::at(dir.join(FILE))
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load(&self) -> Result<PairedFile, ListError> {
        let file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(PairedFile::default());
            }
            Err(error) => return Err(ListError::Unreadable(error.kind().to_string())),
        };
        let mut text = String::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| ListError::Unreadable(error.kind().to_string()))?;
        if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
            return Err(ListError::Unreadable(format!(
                "it is larger than {MAX_FILE_BYTES} bytes"
            )));
        }
        let disk: OnDisk = serde_json::from_str(&text).map_err(|error| {
            ListError::Unreadable(format!(
                "not a list of this app (line {}, column {})",
                error.line(),
                error.column()
            ))
        })?;
        if disk.version != VERSION {
            return Err(ListError::Unreadable(format!(
                "it is version {}, and this app reads version {VERSION}",
                disk.version
            )));
        }
        if disk
            .file
            .computers
            .iter()
            .any(|entry| entry.key_bytes().is_err())
        {
            return Err(ListError::Unreadable(
                "an entry has a key that is not 32 bytes of hex".to_owned(),
            ));
        }
        Ok(disk.file)
    }

    fn write(&self, file: PairedFile) -> Result<(), ListError> {
        let refuse = |error: std::io::Error| ListError::NotWritten(error.kind().to_string());
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(refuse)?;
        }
        let text = serde_json::to_string_pretty(&OnDisk {
            version: VERSION,
            file,
        })
        .map_err(|error| ListError::NotWritten(error.to_string()))?;
        let new = self.path.with_extension("json.new");
        let mut out = fs::File::create(&new).map_err(refuse)?;
        out.write_all(text.as_bytes()).map_err(refuse)?;
        out.sync_all().map_err(refuse)?;
        drop(out);
        fs::rename(&new, &self.path).map_err(refuse)
    }

    /// Reads, changes and writes under the lock. `change` says if it changed
    /// something; else nothing is written.
    fn update<T>(&self, change: impl FnOnce(&mut PairedFile) -> (bool, T)) -> Result<T, ListError> {
        let _held = self.guard();
        let mut file = self.load()?;
        let (changed, out) = change(&mut file);
        if changed {
            self.write(file)?;
        }
        Ok(out)
    }

    /// The list. A missing file is an empty list.
    ///
    /// # Errors
    ///
    /// [`ListError::Unreadable`] for a file that cannot be read, never an
    /// empty list.
    pub fn read(&self) -> Result<PairedFile, ListError> {
        let _held = self.guard();
        self.load()
    }

    /// Adds a computer. An entry with the same key goes: a second pairing
    /// with one computer is one computer (section 8.3).
    ///
    /// # Errors
    ///
    /// Returns a [`ListError`], and writes nothing, when the file cannot be
    /// read or written.
    pub fn add(&self, entry: ComputerEntry) -> Result<(), ListError> {
        self.update(|file| {
            file.computers.retain(|old| old.key != entry.key);
            file.computers.push(entry);
            (true, ())
        })
    }

    /// The name of the person for a computer. An empty name removes it.
    /// `false` when the computer is not in the list.
    ///
    /// # Errors
    ///
    /// Returns a [`ListError`] when the file cannot be read or written.
    pub fn rename(&self, key: &str, name: Option<&str>) -> Result<bool, ListError> {
        let name = name.and_then(crate::pairing::clean_name);
        self.update(
            |file| match file.computers.iter_mut().find(|entry| entry.key == key) {
                Some(entry) => {
                    entry.name = name;
                    (true, true)
                }
                None => (false, false),
            },
        )
    }

    /// The phone got a Welcome of this computer at `at`, by `relay`. Only an
    /// entry that is still in the list changes. `false` when it is not.
    ///
    /// # Errors
    ///
    /// Returns a [`ListError`] when the file cannot be read or written.
    pub fn seen(&self, key: &str, at: i64, relay: Option<String>) -> Result<bool, ListError> {
        self.update(
            |file| match file.computers.iter_mut().find(|entry| entry.key == key) {
                Some(entry) => {
                    entry.last_seen = Some(at);
                    if relay.is_some() {
                        entry.relay = relay;
                    }
                    (true, true)
                }
                None => (false, false),
            },
        )
    }

    /// Removes a computer, and stops to open it at the start when it was the
    /// current one. `false` when it was not in the list.
    ///
    /// # Errors
    ///
    /// Returns a [`ListError`] when the file cannot be read or written.
    pub fn remove(&self, key: &str) -> Result<bool, ListError> {
        self.update(|file| {
            let before = file.computers.len();
            file.computers.retain(|entry| entry.key != key);
            let removed = file.computers.len() != before;
            let was_current = file.current.as_deref() == Some(key);
            if was_current {
                file.current = None;
            }
            (removed || was_current, removed)
        })
    }

    /// The computer to open at the start. Only a paired computer can be
    /// current; another key clears it.
    ///
    /// # Errors
    ///
    /// Returns a [`ListError`] when the file cannot be read or written.
    pub fn set_current(&self, key: Option<&str>) -> Result<(), ListError> {
        self.update(|file| {
            let next = key
                .filter(|key| file.computers.iter().any(|entry| entry.key == *key))
                .map(str::to_owned);
            let changed = file.current != next;
            file.current = next;
            (changed, ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: u8, name: &str) -> ComputerEntry {
        ComputerEntry {
            key: hex::encode(&[key; KEY_BYTES]),
            relay: Some("https://relay.example.org".into()),
            computer_name: Some(name.into()),
            name: None,
            paired_at: 1,
            last_seen: None,
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_list_and_an_add_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        let list = PairedList::in_dir(dir.path());
        assert_eq!(list.read().unwrap(), PairedFile::default());
        list.add(entry(1, "Desk")).unwrap();
        list.add(entry(2, "Laptop")).unwrap();
        // A second pairing with the same computer replaces its entry.
        list.add(entry(1, "Desk again")).unwrap();
        let file = PairedList::in_dir(dir.path()).read().unwrap();
        assert_eq!(file.computers.len(), 2);
        assert_eq!(file.computers[1].called(), "Desk again");
        assert!(!dir.path().join("paired-computers.json.new").exists());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        for text in [
            "not json",
            r#"{"version":2,"computers":[],"current":null}"#,
            r#"{"version":1,"computers":[{"key":"zz","relay":null,"computerName":null,"name":null,"pairedAt":1,"lastSeen":null}],"current":null}"#,
        ] {
            fs::write(&path, text).unwrap();
            let list = PairedList::at(path.clone());
            assert!(matches!(list.read(), Err(ListError::Unreadable(_))));
            assert!(matches!(
                list.add(entry(1, "Desk")),
                Err(ListError::Unreadable(_))
            ));
            assert!(list.remove("x").is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn a_file_over_the_size_limit_cannot_be_read_and_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        // A valid list: JSON permits white space at the end.
        let list = PairedList::at(path.clone());
        list.add(entry(1, "Desk")).unwrap();
        let valid = fs::read_to_string(&path).unwrap();
        let limit = usize::try_from(MAX_FILE_BYTES).unwrap();
        // At the limit, the list reads.
        let at_limit = format!("{valid}{}", " ".repeat(limit - valid.len()));
        fs::write(&path, &at_limit).unwrap();
        assert_eq!(list.read().unwrap().computers.len(), 1);
        // One byte more, and it cannot be read and is not written over.
        let over = format!("{at_limit} ");
        fs::write(&path, &over).unwrap();
        assert!(matches!(list.read(), Err(ListError::Unreadable(_))));
        assert!(list.add(entry(2, "Laptop")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), over);
    }

    #[test]
    fn the_debug_of_an_entry_and_of_the_list_shows_only_the_short_key() {
        let one = entry(0xab, "Desk");
        let file = PairedFile {
            computers: vec![one.clone()],
            current: Some(one.key.clone()),
        };
        for text in [format!("{one:?}"), format!("{file:?}")] {
            assert!(text.contains("abababab"), "{text}");
            assert!(!text.contains(&one.key[..9]), "{text}");
        }
    }

    #[test]
    fn seen_rename_remove_and_current_touch_only_listed_entries() {
        let dir = tempfile::tempdir().unwrap();
        let list = PairedList::in_dir(dir.path());
        let one = entry(1, "Desk");
        list.add(one.clone()).unwrap();
        assert!(list.seen(&one.key, 9, None).unwrap());
        assert!(!list.seen(&"00".repeat(32), 9, None).unwrap());
        assert!(list.rename(&one.key, Some("  Home\u{202e} ")).unwrap());
        list.set_current(Some(&one.key)).unwrap();
        list.set_current(Some("not paired")).unwrap();
        let file = list.read().unwrap();
        assert_eq!(file.current, None, "only a paired computer is current");
        list.set_current(Some(&one.key)).unwrap();
        let file = list.read().unwrap();
        assert_eq!(file.computers[0].last_seen, Some(9));
        assert_eq!(file.computers[0].called(), "Home");
        assert_eq!(file.current.as_deref(), Some(one.key.as_str()));
        assert!(list.remove(&one.key).unwrap());
        assert!(!list.remove(&one.key).unwrap());
        assert_eq!(list.read().unwrap(), PairedFile::default());
    }
}
