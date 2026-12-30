//! `remote.json` and its check, and `remote-seen.json`
//! (`docs/design-phone.md`, sections 9.1 and 9.2).
//!
//! Each program of the same OS user can write to the data directory, so a
//! changed file must not turn on remote access or add a phone:
//!
//! - The file holds a counter and an HMAC-SHA-256 over all of its content.
//!   The key of the HMAC is the file key in the key store, next to the
//!   counter.
//! - A write puts counter + 1 in the file, then in the key store. A read
//!   accepts the counter of the key store or one more (a write that stopped
//!   between the two steps). An older counter is a copy of an old file.
//! - A file that cannot be read, or that fails the check, means "off" with
//!   [`Reason::SettingsChanged`]. The core never replaces it by itself:
//!   only "Reset remote access" writes a new one.
//! - "Last seen" is not in this file: it changes often, so it is in
//!   `remote-seen.json`, with no check. A connection never writes the signed
//!   file, except the one mark "confirmed" of each phone (section 8.3).
//!
//! The file never holds a secret: no key, no pairing secret and no pairing
//! key. A phone is its public key, its name and two marks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aichatrooms_remote::hex;
use aichatrooms_remote::identity::FileKey;
use aichatrooms_remote::view::{Reason, StayAwake};
use aichatrooms_remote::wire::canonical_json;
use hmac::Mac as _;
use serde::{Deserialize, Serialize};

use crate::process::platform;

/// The signed settings file, in the data directory.
pub const FILE: &str = "remote.json";

/// "Last seen" of each phone, with no check (section 9.2).
pub const SEEN_FILE: &str = "remote-seen.json";

/// The mark "off" (section 9.2): its presence alone keeps remote access off
/// at the next start. It has no check, because it can only turn remote
/// access off. "Turn off" and "Reset" write it before each other step; only
/// a "Turn on" that checked and wrote [`FILE`] removes it.
pub const OFF_FILE: &str = "remote-off";

/// The bytes of [`OFF_FILE`]. Only its presence counts.
const OFF_BYTES: &[u8] = b"off\n";

/// The version of the format of [`FILE`].
pub const FORMAT: u32 = 1;

/// The domain of the HMAC, so that the file key signs nothing else.
const MAC_DOMAIN: &[u8] = b"aichatrooms-remote-settings/1\n";

/// The most bytes of [`FILE`] that a read takes. A larger file fails the
/// check.
pub const FILE_MAX: u64 = 256 * 1024;

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

/// One phone in the list of the computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneEntry {
    /// The public key of the device key of the phone, 64 lowercase hex
    /// characters.
    pub key: String,
    /// The name that the phone gave at the pairing, after the clean-up.
    pub name: String,
    pub paired_at: i64,
    /// `false` until the first connection on `aichatrooms/remote/1`, which
    /// proves the device key (section 8.3).
    pub confirmed: bool,
}

/// The content of [`FILE`], with no MAC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub format: u32,
    pub counter: u64,
    pub on: bool,
    pub start_at_login: bool,
    pub stay_awake: StayAwake,
    pub own_relay: Option<String>,
    pub phones: Vec<PhoneEntry>,
}

impl Settings {
    /// The settings of a new file: off, no phone.
    pub fn new() -> Self {
        Self {
            format: FORMAT,
            counter: 0,
            on: false,
            start_at_login: false,
            stay_awake: StayAwake::default(),
            own_relay: None,
            phones: Vec::new(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

/// The file on the disk: the settings and their MAC.
#[derive(Serialize, Deserialize)]
struct Signed {
    settings: serde_json::Value,
    mac: String,
}

/// What a read of [`FILE`] gives before the check.
#[derive(Debug)]
pub enum Raw {
    /// No file: remote access is off, and nothing is wrong.
    Missing,
    /// A file that is not a signed settings file, or too large.
    Unreadable,
    /// A file to check with the file key.
    File(RawFile),
}

/// A file before its check. Its fields are not trusted yet.
#[derive(Debug, Clone)]
pub struct RawFile {
    settings: serde_json::Value,
    mac: String,
    /// What the file says, unchecked. The start of the app reads it before
    /// the key store answers; the service checks it before any use.
    pub claimed: Option<Settings>,
}

/// The path of [`FILE`] in `data_dir`.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// Reads [`FILE`] with no check. It never writes.
pub fn read_raw(data_dir: &Path) -> Raw {
    let path = path(data_dir);
    let bytes = match read_limited(&path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Raw::Missing,
        Err(()) => return Raw::Unreadable,
    };
    let Ok(signed) = serde_json::from_slice::<Signed>(&bytes) else {
        return Raw::Unreadable;
    };
    let claimed = serde_json::from_value::<Settings>(signed.settings.clone()).ok();
    Raw::File(RawFile {
        settings: signed.settings,
        mac: signed.mac,
        claimed,
    })
}

fn read_limited(path: &Path) -> Result<Option<Vec<u8>>, ()> {
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let mut bytes = Vec::new();
    file.take(FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > FILE_MAX {
        return Err(());
    }
    Ok(Some(bytes))
}

/// The result of a check: the settings, and whether the key store must get
/// the counter of the file (a write that stopped between its two steps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub settings: Settings,
    pub store_behind: bool,
}

/// Checks a file with the file key (section 9.2).
///
/// # Errors
///
/// [`Reason::SettingsChanged`] for a file whose MAC does not fit, whose
/// content is not settings of this format, or whose counter is older than
/// the counter of the key store or more than one newer.
pub fn check(raw: &RawFile, key: &FileKey) -> Result<Checked, Reason> {
    let Ok(expected) = hex::decode::<32>(&raw.mac) else {
        return Err(changed("the MAC of remote.json is not readable"));
    };
    let mut mac = mac_for(key);
    mac.update(canonical_json(&raw.settings).as_bytes());
    if mac.verify_slice(&expected).is_err() {
        return Err(changed("remote.json fails its check"));
    }
    let Some(settings) = raw.claimed.clone() else {
        return Err(changed("remote.json has no settings of this app"));
    };
    if settings.format != FORMAT {
        return Err(changed("remote.json has another format"));
    }
    let store_behind = if settings.counter == key.counter {
        false
    } else if Some(settings.counter) == key.counter.checked_add(1) {
        true
    } else {
        return Err(changed(
            "remote.json has another counter than the key store",
        ));
    };
    if settings
        .phones
        .iter()
        .any(|phone| hex::decode::<32>(&phone.key).is_err())
    {
        return Err(changed("remote.json has a phone key that is not readable"));
    }
    Ok(Checked {
        settings,
        store_behind,
    })
}

fn changed(why: &'static str) -> Reason {
    tracing::warn!("{why}; remote access stays off, and the file stays as it is");
    Reason::SettingsChanged
}

fn mac_for(key: &FileKey) -> HmacSha256 {
    // `new_from_slice` takes each key length; 32 bytes is valid for HMAC.
    let mut mac = <HmacSha256 as hmac::KeyInit>::new_from_slice(key.secret_bytes())
        .unwrap_or_else(|_| <HmacSha256 as hmac::KeyInit>::new(&Default::default()));
    mac.update(MAC_DOMAIN);
    mac
}

/// The bytes of a signed file for `settings` with `key`.
///
/// # Errors
///
/// A text for the log when the settings do not serialize.
pub fn signed_bytes(settings: &Settings, key: &FileKey) -> Result<Vec<u8>, String> {
    let value = serde_json::to_value(settings).map_err(|error| error.to_string())?;
    let mut mac = mac_for(key);
    mac.update(canonical_json(&value).as_bytes());
    let signed = Signed {
        settings: value,
        mac: hex::encode(&mac.finalize().into_bytes()),
    };
    serde_json::to_vec_pretty(&signed).map_err(|error| error.to_string())
}

/// Writes [`FILE`] as a new file with mode 0600, then renames it over the
/// old one, so that a crash leaves the old file or the new one.
///
/// # Errors
///
/// A text for the log.
pub fn write_file(data_dir: &Path, bytes: &[u8]) -> Result<(), String> {
    write_private(&path(data_dir), bytes)
}

/// Deletes [`FILE`] and [`SEEN_FILE`]: only "Reset remote access".
///
/// # Errors
///
/// A text for the log.
pub fn delete_files(data_dir: &Path) -> Result<(), String> {
    for name in [FILE, SEEN_FILE] {
        match std::fs::remove_file(data_dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot delete {name}: {error}")),
        }
    }
    Ok(())
}

/// `true` when [`OFF_FILE`] exists, or when the app cannot tell (fail
/// closed).
pub fn off_marked(data_dir: &Path) -> bool {
    data_dir.join(OFF_FILE).try_exists().unwrap_or(true)
}

/// Writes [`OFF_FILE`].
///
/// # Errors
///
/// A text for the log.
pub fn mark_off(data_dir: &Path) -> Result<(), String> {
    write_private(&data_dir.join(OFF_FILE), OFF_BYTES)
}

/// Removes [`OFF_FILE`]; no file is not an error.
///
/// # Errors
///
/// A text for the log.
pub fn unmark_off(data_dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(data_dir.join(OFF_FILE)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot delete {OFF_FILE}: {error}")),
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = path.with_file_name(format!("{name}.tmp"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot write {name}: {error}"))?;
    }
    // A temporary file of an earlier write that stopped: start again.
    let _ = std::fs::remove_file(&temp);
    platform::write_private_file(&temp, bytes)
        .map_err(|error| format!("cannot write {name}: {error}"))?;
    std::fs::rename(&temp, path).map_err(|error| format!("cannot write {name}: {error}"))
}

// ---------------------------------------------------------------------------
// remote-seen.json

/// Reads "last seen" of each phone, by its full key. A file that cannot be
/// read gives an empty list: it holds no right.
pub fn read_seen(data_dir: &Path) -> BTreeMap<String, i64> {
    read_limited(&data_dir.join(SEEN_FILE))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Writes "last seen" of each phone. A failure is only logged.
pub fn write_seen(data_dir: &Path, seen: &BTreeMap<String, i64>) {
    let result = serde_json::to_vec_pretty(seen)
        .map_err(|error| error.to_string())
        .and_then(|bytes| write_private(&data_dir.join(SEEN_FILE), &bytes));
    if let Err(error) = result {
        tracing::warn!(%error, "the last seen times of the phones were not written");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(counter: u64) -> FileKey {
        FileKey::new([7; 32], counter)
    }

    fn file(dir: &Path, settings: &Settings, key: &FileKey) -> RawFile {
        write_file(dir, &signed_bytes(settings, key).unwrap()).unwrap();
        match read_raw(dir) {
            Raw::File(raw) => raw,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_signed_file_passes_with_its_counter_and_one_more() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::new();
        settings.counter = 3;
        settings.on = true;
        let raw = file(dir.path(), &settings, &key(3));
        assert_eq!(
            check(&raw, &key(3)).unwrap(),
            Checked {
                settings: settings.clone(),
                store_behind: false
            }
        );
        // The store has the old counter: the write stopped between its steps.
        assert!(check(&raw, &key(2)).unwrap().store_behind);
        // An old copy of the file, or a counter two ahead, is refused.
        assert_eq!(check(&raw, &key(4)).unwrap_err(), Reason::SettingsChanged);
        assert_eq!(check(&raw, &key(1)).unwrap_err(), Reason::SettingsChanged);
    }

    #[test]
    fn a_changed_byte_or_another_key_fails_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::new();
        let raw = file(dir.path(), &settings, &key(0));
        assert_eq!(
            check(&raw, &FileKey::new([8; 32], 0)).unwrap_err(),
            Reason::SettingsChanged
        );
        let text = std::fs::read_to_string(path(dir.path())).unwrap();
        std::fs::write(
            path(dir.path()),
            text.replace("\"on\": false", "\"on\": true"),
        )
        .unwrap();
        let Raw::File(raw) = read_raw(dir.path()) else {
            panic!("a file")
        };
        assert_eq!(raw.claimed.as_ref().map(|s| s.on), Some(true));
        assert_eq!(check(&raw, &key(0)).unwrap_err(), Reason::SettingsChanged);
    }

    #[test]
    fn the_order_of_the_keys_in_the_file_does_not_matter() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::new();
        let bytes = signed_bytes(&settings, &key(0)).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        // Write the same content again with another layout.
        std::fs::write(path(dir.path()), serde_json::to_vec(&value).unwrap()).unwrap();
        let Raw::File(raw) = read_raw(dir.path()) else {
            panic!("a file")
        };
        assert!(check(&raw, &key(0)).is_ok());
    }

    #[test]
    fn a_missing_file_a_large_file_and_text_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(read_raw(dir.path()), Raw::Missing));
        std::fs::write(path(dir.path()), "not json").unwrap();
        assert!(matches!(read_raw(dir.path()), Raw::Unreadable));
        std::fs::write(path(dir.path()), vec![b' '; FILE_MAX as usize + 1]).unwrap();
        assert!(matches!(read_raw(dir.path()), Raw::Unreadable));
    }

    #[test]
    fn the_seen_file_reads_back_and_a_bad_one_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = BTreeMap::new();
        seen.insert("ab".repeat(32), 5);
        write_seen(dir.path(), &seen);
        assert_eq!(read_seen(dir.path()), seen);
        std::fs::write(dir.path().join(SEEN_FILE), "x").unwrap();
        assert!(read_seen(dir.path()).is_empty());
    }

    #[test]
    fn a_mark_that_the_app_cannot_look_for_counts_as_there() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!off_marked(dir.path()));
        mark_off(dir.path()).unwrap();
        assert!(off_marked(dir.path()));
        unmark_off(dir.path()).unwrap();
        assert!(!off_marked(dir.path()));
        // A folder name with a NUL byte: each OS refuses the look-up with
        // an error that is not "not found". Fail closed: the mark counts.
        let unknown = dir.path().join("a\0b");
        assert!(unknown.join(OFF_FILE).try_exists().is_err());
        assert!(off_marked(&unknown));
    }
}
