//! `update.json`: what the last install did (`docs/design-updater.md`,
//! section 7.4).
//!
//! The update service writes the file in the data directory before it stops
//! the core (`step: "installing"`), and again after the install
//! (`"installed"` or `"failed"`). The next start reads it before it opens
//! the database:
//!
//! - The result for the UI ([`StartFacts::result`]), by the table of section
//!   7.4.
//! - The input of the hub `HubStart::after_update`
//!   ([`StartFacts::after_update`]): `true` only at the first start after an
//!   install of this app (section 7.1, "The first start after an update").
//!   The first start marks the file as seen ([`mark_seen`]), so that a second
//!   start, when the first one did not complete, gets `false`.
//! - The wait for the lock of the data directory ([`StartFacts::wait_for_lock`],
//!   section 7.3): the old process can still hold it.
//!
//! The core deletes the file when the start is complete ([`delete`]). A file
//! that cannot be read is deleted, with a warning, but only by the copy of
//! the app that holds the lock of the data directory ([`read_and_clean`]):
//! the read before the lock ([`read`]) changes nothing. The file has mode 0600
//! (a private access list on Windows), and each write is a new file and a
//! rename, so that a reader never sees half a file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::{InstallResult, UnixMillis};
use crate::process::platform;

/// The name of the file in the data directory.
pub const RECORD_FILE: &str = "update.json";

/// The longest wait for the lock of the data directory at a start that
/// finds the record of an install (section 7.3).
pub const LOCK_WAIT_AFTER_UPDATE: Duration = Duration::from_secs(15);

/// The text of a result when the old version starts again after a step that
/// is not `failed` (section 7.4), for example when the user closed the
/// Windows installer.
pub const NOT_INSTALLED_TEXT: &str = "The update was not installed.";

/// The step of the install that the record holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStep {
    /// The core stops, or the install runs.
    Installing,
    /// The install ended with no error.
    Installed,
    /// The stop of the core or the install failed.
    Failed,
}

/// The content of `update.json` (section 7.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallRecord {
    /// The version that installed the update.
    pub from: String,
    /// The version of the update.
    pub to: String,
    pub step: InstallStep,
    /// The error of a failed step.
    pub error: Option<String>,
    /// The time of the write.
    pub at: UnixMillis,
    /// A start already read the record. Then a later start is not the first
    /// start after the install. An older file has no such key.
    #[serde(default)]
    pub seen: bool,
}

impl InstallRecord {
    /// A record of the step `installing`, with no error.
    pub fn installing(from: &str, to: &str, at: UnixMillis) -> Self {
        Self {
            from: from.to_owned(),
            to: to.to_owned(),
            step: InstallStep::Installing,
            error: None,
            at,
            seen: false,
        }
    }

    /// The same record at another step.
    #[must_use]
    pub fn with_step(&self, step: InstallStep, error: Option<String>, at: UnixMillis) -> Self {
        Self {
            step,
            error,
            at,
            seen: false,
            ..self.clone()
        }
    }
}

/// What a start learns from the record (section 7.4).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartFacts {
    /// The result for the UI. `None` with no record, and for a record of
    /// another version.
    pub result: Option<InstallResult>,
    /// The first start after an install of this app (section 7.1): the
    /// input `HubStart::after_update`.
    pub after_update: bool,
    /// The old process can still hold the lock of the data directory: wait
    /// for it for at most [`LOCK_WAIT_AFTER_UPDATE`] (section 7.3).
    pub wait_for_lock: bool,
}

/// The facts of a start of `version` with `record` (the table of section
/// 7.4).
pub fn start_facts(record: Option<&InstallRecord>, version: &str) -> StartFacts {
    let Some(record) = record else {
        return StartFacts::default();
    };
    let result = if version == record.to {
        Some(InstallResult::Updated {
            from: record.from.clone(),
            to: record.to.clone(),
        })
    } else if version == record.from {
        let text = match (record.step, &record.error) {
            (InstallStep::Failed, Some(error)) => error.clone(),
            _ => NOT_INSTALLED_TEXT.to_owned(),
        };
        Some(InstallResult::Failed {
            from: record.from.clone(),
            to: record.to.clone(),
            text,
        })
    } else {
        None
    };
    StartFacts {
        after_update: result.is_some() && !record.seen,
        wait_for_lock: matches!(
            record.step,
            InstallStep::Installing | InstallStep::Installed
        ),
        result,
    }
}

/// The path of the record in `data_dir`.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(RECORD_FILE)
}

/// Writes `record` to `data_dir`: a new private file, then a rename over the
/// old one.
///
/// # Errors
///
/// Returns the error of the write, the sync or the rename. The old file
/// stays then.
pub fn write(data_dir: &Path, record: &InstallRecord) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(record).map_err(std::io::Error::other)?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| std::io::Error::other(error.to_string()))?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary = data_dir.join(format!("{RECORD_FILE}.{suffix}.tmp"));
    let written = platform::write_private_file(&temporary, &bytes).and_then(|()| {
        // The data reaches the disk before the rename, so that a stop of the
        // computer leaves the old file or the new one.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&temporary)?
            .sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&temporary, path(data_dir)));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    renamed
}

/// The record of `data_dir`: `Ok(None)` with no file, `Err` with the text
/// of a file that cannot be read or parsed.
fn load(data_dir: &Path) -> Result<Option<InstallRecord>, String> {
    let bytes = match std::fs::read(path(data_dir)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_slice::<InstallRecord>(&bytes)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// Reads the record of `data_dir`, and changes nothing. `None` when there is
/// no file, and for a file that cannot be read or parsed.
pub fn read(data_dir: &Path) -> Option<InstallRecord> {
    load(data_dir).unwrap_or_else(|error| {
        tracing::debug!(%error, file = RECORD_FILE, "the record of the update cannot be read");
        None
    })
}

/// [`read`], for the copy of the app that holds the lock of the data
/// directory: a file that cannot be read or parsed is deleted, with a
/// warning that names only the file.
pub fn read_and_clean(data_dir: &Path) -> Option<InstallRecord> {
    load(data_dir).unwrap_or_else(|error| {
        tracing::warn!(%error, file = RECORD_FILE, "the record of the update is damaged; it is deleted");
        delete(data_dir);
        None
    })
}

/// Marks `record` as seen in `data_dir`, so that a later start is not the
/// first start after the install. A failure gives only a warning: the later
/// start then also restarts the passed gate limits, which loses nothing.
pub fn mark_seen(data_dir: &Path, record: &InstallRecord) {
    let seen = InstallRecord {
        seen: true,
        ..record.clone()
    };
    if let Err(error) = write(data_dir, &seen) {
        tracing::warn!(%error, file = RECORD_FILE, "cannot mark the record of the update as seen");
    }
}

/// Deletes the record of `data_dir`. A missing file is no error; another
/// failure gives a warning.
pub fn delete(data_dir: &Path) {
    match std::fs::remove_file(path(data_dir)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, file = RECORD_FILE, "cannot delete the record of the update");
        }
    }
}

/// Writes `bytes` to the record file as they are. Tests use it for a
/// damaged file.
#[cfg(any(test, feature = "test-support"))]
pub fn write_raw_for_tests(data_dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path(data_dir), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(step: InstallStep, error: Option<&str>) -> InstallRecord {
        InstallRecord {
            from: "0.2.0".into(),
            to: "0.3.0".into(),
            step,
            error: error.map(str::to_owned),
            at: 1_798_561_091_280,
            seen: false,
        }
    }

    #[test]
    fn the_json_has_the_form_of_the_design() {
        let value = serde_json::to_value(record(InstallStep::Installing, None)).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "from": "0.2.0", "to": "0.3.0", "step": "installing",
                "error": null, "at": 1_798_561_091_280_i64, "seen": false })
        );
        // The form of section 7.4, with no key `seen`, parses.
        let parsed: InstallRecord = serde_json::from_str(
            r#"{ "from": "0.2.0", "to": "0.3.0", "step": "installing", "error": null, "at": 1798561091280 }"#,
        )
        .unwrap();
        assert_eq!(parsed, record(InstallStep::Installing, None));
    }

    /// Each row of the table of section 7.4.
    #[test]
    fn each_row_of_the_table_gives_its_result() {
        for step in [
            InstallStep::Installing,
            InstallStep::Installed,
            InstallStep::Failed,
        ] {
            // The version `to`: updated.
            let facts = start_facts(Some(&record(step, None)), "0.3.0");
            assert_eq!(
                facts.result,
                Some(InstallResult::Updated {
                    from: "0.2.0".into(),
                    to: "0.3.0".into()
                }),
                "{step:?}"
            );
            assert!(facts.after_update);
            // Another version: nothing.
            let facts = start_facts(Some(&record(step, Some("x"))), "0.4.0");
            assert_eq!(facts.result, None);
            assert!(!facts.after_update);
        }
        // The version `from`, step `failed`: the error.
        let facts = start_facts(
            Some(&record(InstallStep::Failed, Some("no space"))),
            "0.2.0",
        );
        assert_eq!(
            facts.result,
            Some(InstallResult::Failed {
                from: "0.2.0".into(),
                to: "0.3.0".into(),
                text: "no space".into()
            })
        );
        assert!(facts.after_update);
        assert!(!facts.wait_for_lock);
        // The version `from`, another step: "not installed".
        for step in [InstallStep::Installing, InstallStep::Installed] {
            let facts = start_facts(Some(&record(step, None)), "0.2.0");
            assert_eq!(
                facts.result,
                Some(InstallResult::Failed {
                    from: "0.2.0".into(),
                    to: "0.3.0".into(),
                    text: NOT_INSTALLED_TEXT.into()
                })
            );
            assert!(facts.after_update && facts.wait_for_lock);
        }
        // No record: a normal start.
        assert_eq!(start_facts(None, "0.2.0"), StartFacts::default());
    }

    /// Section 7.1: `after_update` only at the first start after an install.
    #[test]
    fn a_seen_record_is_not_the_first_start_after_the_install() {
        let seen = InstallRecord {
            seen: true,
            ..record(InstallStep::Installed, None)
        };
        let facts = start_facts(Some(&seen), "0.3.0");
        assert!(facts.result.is_some());
        assert!(!facts.after_update);
    }

    #[test]
    fn a_write_then_a_read_gives_the_record_with_a_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), None);
        let first = record(InstallStep::Installing, None);
        write(dir.path(), &first).unwrap();
        assert_eq!(read(dir.path()), Some(first.clone()));
        let second = first.with_step(InstallStep::Failed, Some("e".into()), 5);
        write(dir.path(), &second).unwrap();
        assert_eq!(read(dir.path()), Some(second.clone()));
        // No temporary file stays.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        // The file is private: `platform::write_private_file` makes it, and
        // its own tests check the mode on each system.
        assert_eq!(names, vec![RECORD_FILE.to_owned()]);
        mark_seen(dir.path(), &second);
        assert!(read(dir.path()).unwrap().seen);
        delete(dir.path());
        assert_eq!(read(dir.path()), None);
        // A second delete is no error.
        delete(dir.path());
    }

    /// Review of PR #579: only the copy that holds the lock deletes a
    /// damaged file.
    #[test]
    fn only_read_and_clean_deletes_a_damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        for bytes in [
            &b"{ not json"[..],
            br#"{ "from": "0.2.0", "step": "other" }"#,
        ] {
            write_raw_for_tests(dir.path(), bytes).unwrap();
            assert_eq!(read(dir.path()), None);
            assert!(path(dir.path()).exists(), "read changes nothing");
            assert_eq!(read_and_clean(dir.path()), None);
            assert!(!path(dir.path()).exists());
        }
    }
}
