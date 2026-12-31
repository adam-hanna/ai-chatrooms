//! `phone.json`: the settings of this phone (`docs/design-phone.md`, sections
//! 16.1 and 17). Only settings of the phone itself, never a room, a message
//! or a key (R2, section 9.3).
//!
//! - `lock`: the app lock, on by default. The command that turns it off needs
//!   the proof (section 16.1); a patch cannot change it.
//! - `showNames`: "Show room and agent names" in a notice, off by default
//!   (section 17).
//! - `notices`: a switch for each kind of notice of section 17, with the
//!   defaults of the desktop (each one on). The notices `new_phone` and
//!   `not_saved` have no switch: the user cannot turn them off.
//! - `name`: the name that this phone gives at a pairing.
//!
//! The rules of the list of computers hold here too: **a file that cannot be
//! read is never written over**, its defaults apply (so the lock is on), and
//! a write is a new file and a rename under one lock.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use aichatrooms_remote::pairing;
use serde::{Deserialize, Serialize};

/// The file name in the data folder of the app.
pub const FILE: &str = "phone.json";

/// The largest file that the app reads.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

/// The name of a phone until the user types one.
pub fn default_name() -> String {
    if cfg!(target_os = "ios") {
        "iPhone".to_owned()
    } else if cfg!(target_os = "android") {
        "Android phone".to_owned()
    } else {
        "Phone".to_owned()
    }
}

/// A switch for each kind of notice that the user can turn off (section 17).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NoticeSwitches {
    pub approval: bool,
    pub agent_error: bool,
    pub guardrail: bool,
    pub quiet: bool,
    pub api_key_route: bool,
}

impl Default for NoticeSwitches {
    fn default() -> Self {
        Self {
            approval: true,
            agent_error: true,
            guardrail: true,
            quiet: true,
            api_key_route: true,
        }
    }
}

impl NoticeSwitches {
    /// Is the kind on? A kind with no switch (`new_phone`, `not_saved`, and
    /// each kind that this build does not know) is always on.
    pub fn allows(&self, kind: &str) -> bool {
        match kind {
            "approval" => self.approval,
            "agent_error" => self.agent_error,
            "guardrail" => self.guardrail,
            "quiet" => self.quiet,
            "api_key_route" => self.api_key_route,
            _ => true,
        }
    }
}

/// The settings of this phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PhoneSettings {
    pub lock: bool,
    pub show_names: bool,
    pub notices: NoticeSwitches,
    pub name: String,
}

impl Default for PhoneSettings {
    fn default() -> Self {
        Self {
            lock: true,
            show_names: false,
            notices: NoticeSwitches::default(),
            name: default_name(),
        }
    }
}

/// A change of the settings from the screen "This phone". Each field is
/// optional. The lock is not here: it has its own command with the proof.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub show_names: Option<bool>,
    pub notices: Option<NoticeSwitches>,
    pub name: Option<String>,
}

/// The settings as read, and why the file did not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub settings: PhoneSettings,
    pub problem: Option<String>,
}

/// The file of the settings. Keep one for each file.
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    lock: Mutex<()>,
}

impl SettingsFile {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE),
            lock: Mutex::new(()),
        }
    }

    fn read(&self) -> Loaded {
        let unreadable = |why: String| Loaded {
            settings: PhoneSettings::default(),
            problem: Some(format!("The settings of this phone did not read: {why}")),
        };
        match fs::metadata(&self.path) {
            Ok(meta) if meta.len() > MAX_FILE_BYTES => {
                return unreadable("the file is too large".to_owned());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Loaded {
                    settings: PhoneSettings::default(),
                    problem: None,
                };
            }
            Err(error) => return unreadable(error.kind().to_string()),
        }
        match fs::read_to_string(&self.path) {
            Ok(text) => match serde_json::from_str::<PhoneSettings>(&text) {
                Ok(settings) => Loaded {
                    settings,
                    problem: None,
                },
                Err(_) => unreadable("the file is not valid".to_owned()),
            },
            Err(error) => unreadable(error.kind().to_string()),
        }
    }

    /// The settings now.
    pub fn load(&self) -> Loaded {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.read()
    }

    /// Applies a patch.
    ///
    /// # Errors
    ///
    /// A sentence, and nothing written, when the file does not read, when the
    /// name is empty after the clean-up, or when the write fails.
    pub fn apply(&self, patch: &Patch) -> Result<PhoneSettings, String> {
        self.change(|next| {
            if let Some(show) = patch.show_names {
                next.show_names = show;
            }
            if let Some(notices) = &patch.notices {
                next.notices = notices.clone();
            }
            if let Some(name) = &patch.name {
                next.name = pairing::clean_name(name)
                    .ok_or_else(|| "Give this phone a name.".to_owned())?;
            }
            Ok(())
        })
    }

    /// Sets the app lock. Only the command with the proof calls it.
    ///
    /// # Errors
    ///
    /// As [`SettingsFile::apply`].
    pub fn set_lock(&self, on: bool) -> Result<PhoneSettings, String> {
        self.change(|next| {
            next.lock = on;
            Ok(())
        })
    }

    fn change(
        &self,
        edit: impl FnOnce(&mut PhoneSettings) -> Result<(), String>,
    ) -> Result<PhoneSettings, String> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let loaded = self.read();
        if let Some(why) = loaded.problem {
            return Err(why);
        }
        let mut next = loaded.settings;
        edit(&mut next)?;
        self.write(&next)?;
        Ok(next)
    }

    fn write(&self, settings: &PhoneSettings) -> Result<(), String> {
        let refuse = |error: std::io::Error| {
            format!(
                "The settings of this phone were not saved: {}",
                error.kind()
            )
        };
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(refuse)?;
        }
        let text = serde_json::to_string_pretty(settings)
            .map_err(|error| refuse(std::io::Error::other(error)))?;
        let tmp = self.path.with_extension("json.tmp");
        let mut out = fs::File::create(&tmp).map_err(refuse)?;
        out.write_all(text.as_bytes()).map_err(refuse)?;
        out.sync_all().map_err(refuse)?;
        drop(out);
        fs::rename(&tmp, &self.path).map_err(refuse)
    }

    /// Removes the file ("Start again on this phone").
    ///
    /// # Errors
    ///
    /// A sentence when the file exists and the removal fails.
    pub fn remove(&self) -> Result<(), String> {
        let _held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "The settings of this phone were not removed: {}",
                error.kind()
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_is_on_and_the_names_are_off_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = SettingsFile::in_dir(dir.path()).load();
        assert_eq!(loaded.problem, None);
        assert!(loaded.settings.lock);
        assert!(
            !loaded.settings.show_names,
            "no names on the lock screen by default"
        );
        assert_eq!(loaded.settings.notices, NoticeSwitches::default());
    }

    #[test]
    fn a_patch_is_kept_and_cannot_change_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let file = SettingsFile::in_dir(dir.path());
        let patch: Patch = serde_json::from_value(serde_json::json!({
            "showNames": true,
            "name": "  My phone\u{202e}\n",
            "lock": false,
        }))
        .unwrap();
        let next = file.apply(&patch).unwrap();
        assert!(next.show_names);
        assert_eq!(next.name, "My phone");
        assert!(next.lock, "a patch never turns the lock off");
        assert_eq!(SettingsFile::in_dir(dir.path()).load().settings, next);
        assert!(
            file.apply(&Patch {
                name: Some("  ".into()),
                ..Patch::default()
            })
            .is_err()
        );
        assert!(!file.set_lock(false).unwrap().lock);
    }

    #[test]
    fn new_phone_and_not_saved_cannot_be_turned_off() {
        let off = NoticeSwitches {
            approval: false,
            agent_error: false,
            guardrail: false,
            quiet: false,
            api_key_route: false,
        };
        for kind in [
            "approval",
            "agent_error",
            "guardrail",
            "quiet",
            "api_key_route",
        ] {
            assert!(!off.allows(kind), "{kind}");
        }
        assert!(off.allows("new_phone"));
        assert!(off.allows("not_saved"));
    }

    #[test]
    fn a_file_that_does_not_read_keeps_the_lock_on_and_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), "{ not json").unwrap();
        let file = SettingsFile::in_dir(dir.path());
        let loaded = file.load();
        assert!(loaded.problem.is_some());
        assert!(loaded.settings.lock);
        assert!(file.set_lock(false).is_err());
        assert!(file.apply(&Patch::default()).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join(FILE)).unwrap(),
            "{ not json"
        );
    }
}
